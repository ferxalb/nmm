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
*Superseded in Phase 1.4 (§5): publication now goes to a fresh generation name, and the writer
removes temporary leftovers.*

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


## 5. Phase 1.4 engineering notes

Evidence and verdicts are in [PHASE1.4.md](PHASE1.4.md). Each topic has its own reference:
[CONCURRENCY.md](CONCURRENCY.md) (locks, lock order, Loom, the `unsafe` inventory U1–U5),
[RESOURCE_MODEL.md](RESOURCE_MODEL.md) (budgets), [FAILURE_MODEL.md](FAILURE_MODEL.md) (fault
points, guarantees per failure, the SIGKILL campaign) and [INVARIANTS.md](INVARIANTS.md) (I-IX2
amended, I-IX3a, I-IX5, I-IX6, I-B1, I-B2).

**Why generations, not rename-over.** POSIX keeps a renamed-over or unlinked file alive for
existing mappings. Windows refuses the rename. A unique name per publication makes publication
the same on both, and it leaves deletion as the only operation that touches a file another
process may have mapped. Deletion is done only by the writer, after the replacement is
durable.

**Why a lock file and not a lease.** The writer is a local process, so an OS lock is released
by the kernel when the process dies, including on SIGKILL. A lease would need clocks and
renewal. Remote, multi-host writers are out of scope (no distributed orchestration).

**Why strict admission plus a short wait.** With strict admission and no wait, the budget is
honoured, but concurrent readers that pin partitions turn into 503s. The exploratory sweep
showed 7–83 % (PHASE1.4.md §B3). Waiting longer than a typical search (100 ms, against a 5 s
HTTP deadline) converts most of them into small delays. A non-strict budget (RocksDB's
`strict_capacity_limit=false`) was rejected: it would make the limit advisory.

**Fault points.** `nmm_core::fault::hit("<name>")` costs one relaxed atomic load when no rule is
installed. `NMM_FAULT=point@n=action` is read once per process. Actions: `kill` (SIGKILL self),
`nospace` (ENOSPC), `eio`. Tests use `fault::scoped(rules, f)`, which is thread-local, so
parallel tests do not interfere. Points are listed in FAILURE_MODEL.md §1.

**Deliberately not done.** `store.rs` (1,987 lines) was not split. The P1-A rule allows a split
only where the result is independently testable, and the commit path is covered as a whole by
the model, power-loss and SIGKILL tests. A mechanical split would add risk without a test
boundary. The cache and budget extraction from `nmm-index/lib.rs` was done, because Loom needed
it.

## 6. Phase 1.5: the engineering contract

The permanent rules P-1 … P-7 (`INVARIANTS.md`) are implemented by the following contract. A
change that cannot meet one of these points needs a written exception in this section.

### 6.1 Ownership and lifecycle

| Object | Owner | Lifetime | Released by |
|---|---|---|---|
| `Store` | the process | process | drop |
| writer lock (`LOCK`, OS file lock; local stores) | the `Store` opened with `open_local_writer` | that `Store` | drop or process exit (the OS releases it, also on SIGKILL) |
| writer lease (a time bound, `DEFAULT_LEASE` = 600 s) | each transaction, compaction and merge | from its first segment upload to its publication | exceeding it fails the operation with `Conflict` before publication, because GC (grace = 3 × lease) may by then have reclaimed its unpublished segments |
| `Txn` | the caller of `begin()` | until `commit()` or drop | drop discards staged segments (they become orphans, reclaimed after `grace`) |
| pending publication (`Store::pending`) | the `Store` | from an `Unknown` outcome until `reconcile()` decides it | `reconcile()`; `begin()` calls it first |
| merge output (`mrg-…` temp, then `seg/<id>`) | the writer thread | until its manifest is published or the call fails | a failed merge leaves an orphan segment, reclaimed after `grace` |
| `tmp` file of `LocalBackend::create_if_absent` | the call | the call | `RemoveOnDrop` guard on every path (Phase 1.5 fix: it leaked on error paths) |
| served connection (tiny_http) | one pool thread | until close, IO timeout or server exit | `ActiveConn` guard decrements the active count on every exit path |
| rejected connection | the rejection thread | ≤ 250 ms drain | closed after the canned 503 |
| index partitions, budgets | unchanged from Phase 1.4 (`CONCURRENCY.md` §3, `RESOURCE_MODEL.md`) | | |

### 6.2 Deterministic state transitions separated from I/O

Decisions with many cases are pure functions over observed facts, unit-tested exhaustively,
and called by the I/O code:

- `nmm_core::outcome::decide(observed, settles_on_return, lease_ok, redriven) -> Decision`:
  the publication outcome of R-5. The I/O side (`Store::observe`, `reconcile_publication`,
  `confirm_fence`) only gathers `Observed` and executes `Decision`.
- `nmm_core::maintenance::plan(sizes, options, target) -> Vec<Range>`: which adjacent segments
  merge. The I/O side (`Store::merge_segments`) copies frames and publishes.

### 6.3 Threads and lock order

- **Store state** (`RwLock<State>`) and the **pending publication** (`Mutex`) are leaf locks:
  no other lock is taken while either is held, and `reconcile` drops the pending lock before
  `refresh` takes the state lock. Backend I/O happens under the pending lock only (it
  serialises reconcilers by design), never under the state lock except the in-memory apply.
- **Single state-changing thread** in `nmm serve` (S-C2): commits, `reconcile`, `merge_segments`
  run on `nmm-writer`. `checkpoint`, `gc` and `footprint` run on `nmm-maint`; they only read
  state or delete unreferenced objects, which GC liveness (`FORMAT.md` §4) makes safe against a
  concurrent writer.
- `refresh()` may be called from any thread: since Phase 1.5 it never rewinds and never applies
  on top of a state that moved (S-C1).

### 6.4 Arithmetic, allocation and inputs

- Sizes from disk or the network are validated before allocation (Phase 0 rule, unchanged).
- New Phase 1.5 arithmetic on counts and bytes uses `saturating_*` where an overflow is
  conceivable (budget sums, free-space products, nofile estimate) and plain arithmetic only
  where the operands are bounded by construction (counters of in-process events).
- Every new queue is bounded: the rejection queue (64), the request queue (`--queue-depth`),
  the write wait (`--write-timeout-ms`), maintenance work per run (`--merge-max-input-bytes`,
  `--gc-max-deletes`).

### 6.5 Fault injection stays local

Fault points are configured only by the `NMM_FAULT` environment variable of the process, or by
`fault::set` in tests. No HTTP route, header or CLI flag of `nmm serve` reaches them, so a remote
client cannot trigger one.

### 6.6 `unsafe` added in Phase 1.5

| ID | Where | What | Why it is sound |
|---|---|---|---|
| U6 | `nmm-cli/src/serve.rs` `free_bytes` | `libc::statvfs` into `MaybeUninit<statvfs>` | The path is a NUL-terminated `CString` that outlives the call; the out-pointer is a properly sized and aligned `statvfs`; the value is read (`assume_init`) only after the call returned 0. Read-only syscall; no aliasing. |

No `unsafe` was added to `nmm-core` or `nmm-index`. The vendored `tiny_http` patch adds none.

### 6.7 Server threads never panic on their own I/O side channels

A thread of `nmm serve` (accept, rejection, connection, intake, worker, writer, indexer,
maintenance) must not panic on a failure it does not own: a full log disk, a refused thread or a
failed descriptor duplication. Each of these ended a thread for good in Phase 1.5 testing
(AUDIT F15-6, F15-7). Rules:

- Log with `elog!` (`serve.rs`), never `eprintln!`/`println!`, which panic when the write fails.
- Start threads with `thread::Builder::spawn` and handle the error.
- No `unwrap` on I/O results on these threads. The remaining `unwrap`s in `serve.rs` are of
  three kinds. (1) Mutex poisoning of the request queue: no code that can panic runs under that
  lock. (2) `Header::from_bytes` of ASCII values: constants, hex digests, integers. (3)
  `serde_json` serialization of a `Value` or of a search response, which cannot fail for these
  types: string keys only, and non-finite floats serialize as `null`.
- A dropped reply channel is reported to the client as `indeterminate`, because the writer may
  have committed before it went away (AUDIT F15-8).
