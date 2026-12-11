# NMM — Engineering notes (Phase 1.3)

Module boundaries, ownership, lifecycle and resource contracts, as they stand after Phase 1.3.
The invariants themselves are listed in [INVARIANTS.md](INVARIANTS.md). Evidence for the
numbers is in [BENCHMARKS.md](BENCHMARKS.md) §Phase 1.3 and `bench-results/p1.3/`.

## 1. Responsibility map (audit, Workstream A)

| Responsibility | Where it lives | Notes from the Phase 1.3 audit |
|---|---|---|
| Physical formats (segment, records, manifest) | `nmm-core/{segment,record,manifest,enc}.rs` | Small, pure encode/decode modules with bounds-checked decoders (`enc::Dec`). No change. |
| Hashing, chunking, compression kernels | `hash.rs`, `chunker.rs`, `codec.rs` | Native code is already linked and dispatched at runtime: BLAKE3 (crate SIMD/asm backends) and zstd (C library). zstd contexts are **already reused per thread** (`codec.rs` thread-locals `CCTX`/`DCTX`/`SDCTX`). Workstream D's "reusable worker-local contexts" was therefore already done. |
| Catalog, transactions, commit publication, snapshots, retention, compaction, GC | `store.rs` (1,987 lines: `Store`, `State`, `Txn`, compaction, GC, pins) | **Oversized.** One `impl Store` spans lines 341–1500. The ownership is clear (one `RwLock<State>`, one writer `Txn`), but compaction and GC deserve their own modules. **Not split this phase:** no defect was found there, the model test covers it, and moving ~600 lines carries regression risk without a measured benefit (Engineering law: no rewrite to reduce line counts). Proposed split: `store/{catalog,txn,compact,gc,pins}.rs` with `State` private to `catalog`. |
| Platform I/O and remote backends | `backend.rs` (`Backend` trait: Local, Fault, PowerLoss), `s3.rs` | `dyn Backend` is the one virtual-dispatch boundary. It is justified: it is selected at runtime, the I/O cost dominates the call, and the test backends need it. |
| Retrieval, ranking, delivery | `nmm-index/src/lib.rs` | `search` and `search_multi` duplicate ~80 lines of hit construction and budget packing. Left as is because the cross-namespace merge needs different loop control. Candidate for a shared `deliver()` helper. |
| Index lifecycle, cache | `nmm-index/src/lib.rs` (`NsCache`, `get_or_open_ns`, `update_partition`) | Phase 1.3 split `update` into a per-partition `update_partition` with explicit failure handling (E1). Opens are now single-flight per namespace. |
| Side table (fragment / key / occurrence metadata) | **new** `nmm-index/src/side.rs` | Extracted from `lib.rs`. Owns the in-memory delta, the immutable checkpoint base, the log replay and checkpoint I/O. `lib.rs` uses accessors only. The flat Phase 1.2 representation (`key_names`, `frag_head`, `occs`, `by_hash`) is gone, so it can no longer be used inconsistently. |
| HTTP and CLI | `nmm-cli/{serve,main}.rs` | `/v1/stats` and `/metrics` now expose index cache counters (additive). |

Global mutable state: the thread-local zstd contexts (per thread, intended), two
`static AtomicU64` temporary-file counters (unique names only), and environment reads at
`Index::open_or_create` (`NMM_INDEX_CACHE_NS`, `NMM_INDEX_CKPT`) and at checkpoint open
(`NMM_INDEX_NO_MMAP`). There is no other global mutable state.

## 2. Partition lifecycle and ownership (Workstream B)

```
Index ──owns──► Mutex<NsCache> { entries (LRU, ≤ max_open), live (Weak), opening (per-ns gates) }
NsPartition ──owns──► Tantivy Index + IndexReader, RwLock<NsSide>, Mutex<File> side log, payload
NsSide ──owns──► Option<Base> (mmap of frags.ckpt, immutable) + delta (heap)
```

- **Opening** happens under the namespace's gate only, never under the cache mutex. Two misses on
  different namespaces open concurrently. Two misses on the same namespace open once (the
  second waits, then finds the instance).
- **Eviction** removes the cache's handle. The partition is freed (heap released, mapping dropped,
  Tantivy files closed) when the last in-flight search drops its `Arc`. Victims are dropped
  after the cache mutex is released, so freeing ~100 MB never blocks other lookups.
- **Update** holds `update_lock` (a single updater per `Index`). It mutates the side table under
  its write lock in bounded batches. It writes a checkpoint under the *read* lock, because only
  `update` mutates and it holds `update_lock`. It takes the write lock again only to swap in the
  new base, which takes milliseconds.
- **Failure** of `update_partition` discards the instance (I-L2).

### Resource accounting

`Index::cache_stats()` (also in `/v1/stats` → `index.cache` and `/metrics`):

| field | meaning |
|---|---|
| `open_partitions`, `max_open` | cached handles, capacity |
| `hits`, `misses`, `evictions`, `opens` | an `open` is a miss served from disk (not by revival) |
| `open_ms_total`, `open_ms_max` | wall time spent opening |
| `checkpoint_opens`, `replayed_log_bytes`, `rejected_checkpoints` | how opens loaded their side tables |
| `side_heap_bytes` | anonymous memory of cached side tables (delta + visibility cache + heap-loaded bases) |
| `side_mapped_bytes` | bytes of mapped checkpoints: **file-backed**, resident only where touched, reclaimable by the kernel |

These figures leave out Tantivy's own mmaps (term dictionaries, postings, fast fields), the page
cache, the allocator overhead, and evicted partitions still held by in-flight searches. File
descriptors are bounded by `max_open × (Tantivy segment files + 2)` plus in-flight holders.

**Not done: byte-weighted capacity.** The cache bounds the partition *count*. With checkpoints,
a cached partition's anonymous memory is the visibility cache (8 B/key) plus a delta of at most
`max_tail` (4 MiB) of log. The size of its mapped bytes depends on the namespace, but those bytes
are reclaimable page cache. A byte budget would need per-partition Tantivy mmap accounting. It
remains an open item, motivated by RocksDB's charge model ([RESEARCH.md](RESEARCH.md) R13-2).

## 3. The side-table checkpoint (`frags.ckpt`, format v1)

A derived, optional file per partition. Older binaries ignore it, and the index format number
is unchanged (2). Little-endian. Every section starts 8-byte aligned. Offsets are computed from
the counts with checked arithmetic and are never read from disk.

```
header 128 B   magic "NMMSIDE\x01" | version u32=1 | flags u32 | log_len u64 | n_keys u64
               | n_frags u64 | n_occs u64 | key_blob_len u64 | log_tail_hash[16]
               | body_blake3[32] | reserved[8] | header_blake3[..16]
key_off        (n_keys+1) × u64      prefix offsets into key_blob
key_blob       concatenated UTF-8 keys
key_sorted     n_keys × u32          key ids sorted by key bytes (writer lookups)
frag_hash      n_frags × [u8;16]     fragment BLAKE3-128, by fragment number
frag_sorted    n_frags × u32         fragment numbers sorted by hash (writer dedup lookups)
occ_start      (n_frags+1) × u32     CSR offsets into occs
occs           n_occs × 28 B         key u32 | version u64 | off u64 | len u32 | line u32
```

`log_tail_hash = BLAKE3(log_len_le ‖ log[log_len − min(64 KiB, log_len) .. log_len])[..16]`.

**Why this layout.** It lets search answer from the mapped bytes without parsing:
`frag_hash[fno]`, `occ_start[fno..fno+2]` and the contiguous occurrences are three random
accesses. Writers dedup by binary search on `frag_sorted` and `key_sorted` instead of
rebuilding two hash maps. Those maps cost ~300 ms to build for the largest namespace in
Phase 1.2. A new checkpoint's `frag_sorted` merges the base's sorted order with the sorted delta
in O(F).

**Write.** Temporary file → stream every section through BLAKE3 → write the header → fsync →
rename over `frags.ckpt` → fsync the directory. After a crash only a `frags.ckpt.<pid>.<n>.tmp`
can remain (not cleaned automatically; harmless). On Windows, renaming over a mapped file can
fail. That only skips the checkpoint (not executed on Windows: see PORTABILITY.md).

**Cost** (scale store, measured): checkpoints total 364 MB on disk for 247 MB of side logs
(1.47×), adding 13 % to the 2.72 GiB index. Writing the largest one (swezero4_9, 1.45M
fragments, 84 MB) took ~0.6 s on top of its 0.44 s replay, during the one-time migration on
first open.

## 4. `unsafe` inventory added in Phase 1.3

One block: `Mmap::map(&file)` in `side.rs::Base::open`. Contract: the file must not change while
mapped. NMM publishes checkpoints only by rename and never writes one in place (I-IX2). Every
access then goes through bounds-checked slices of a validated length, with `from_le_bytes` (no
pointer casts, no alignment assumptions). The remaining risk is a third party truncating the
file while it is mapped, which would raise SIGBUS on Unix (the same exposure as Tantivy's
`MmapDirectory`). `NMM_INDEX_NO_MMAP=1` turns mapping off entirely.
