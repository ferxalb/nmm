# NMM — Primary-Source Research (Phase 0 – Phase 1.4)

Status legend:

- **[read]** = primary source fetched and read directly during Phase 0 or Phase 1.1 (2026-12-10).
- **[measured]** = independently measured by NMM's own reproducible benchmarks (see `BENCHMARKS.md` and `PHASE1.1.md`).
- Vendor claims are explicitly labelled *vendor claim* and never treated as verified.

---

# Phase 1.5 — Evidence ledger (2026-12-11)

**[read]** means the primary source was read in this session; quotes are verbatim.

| ID | Source | Finding | Consequence for NMM |
|---|---|---|---|
| R15-1 | RocksDB wiki, *MANIFEST* (github.com/facebook/rocksdb/wiki/MANIFEST) **[read]** | "A Version (or RocksDB state snapshot) is constructed by joining a sequence of version-edits." "When a manifest log file exceeds a certain size, a new manifest log file is created with the snapshot of the RocksDB state." "Upon successful update to CURRENT file, the redundant manifest logs are purged." | The alternative to full-snapshot manifests is an edit log with size-triggered snapshot rollover behind a mutable `CURRENT` pointer. NMM's manifests are immutable create-if-absent objects (the fencing and the R-5 decision rest on that), and an object store has no atomic append. Rejected for Phase 1.5 (would be a format change with a mutable pointer). Instead the manifest's size is bounded by bounding the live segment count (merge, S-M2). |
| R15-2 | SlateDB RFC 0026 (GC boundary / fencing of lagging writers) | **Not re-read:** `slatedb.io/rfcs/0026-gc-boundary/` and `slatedb.io/rfcs/` returned 404 this session. The boundary design in NMM was adopted in Phase 1.2/1.4 from SlateDB's GC design page (Phase 1.2 ledger). | No new claim rests on it. |
| R15-3 | Cloudflare R2, *Consistency* (developers.cloudflare.com/r2/reference/consistency/) **[read]** | A write "may still commit after the negative read has returned." "Reads are never stale, but they do not wait for or cancel earlier writes." Retrying with `If-None-Match: *` "fails with `412 PreconditionFailed` if the ambiguous write did in fact commit." "Competing conditional writes to the same key are serialized." | S-O1: a 404 after an ambiguous create is never an abort on a remote backend; the store re-drives the identical conditional create (safe because conditional writes are serialized), and otherwise reports `Indeterminate`. |
| R15-4 | SQLite, *Atomic Commit* (sqlite.org/atomiccommit.html) **[read]** | "SQLite further assumes that write operations will be reordered by the operating system." "On most platforms two separate flush (or fsync()) operations are required." It syncs the directory containing the rollback journal together with the journal "to protect the hot journal's name", and does not trust fsync fully ("often the IDE disk control lies"). | Confirms the Phase 0 ordering (fsync file, link/rename, fsync directory) and that a failed barrier proves nothing; NMM goes further and reports a failed directory fsync after the link as `Indeterminate` (S-O3). Physical power loss is outside what NMM tests (`PHASE1_CLOSURE.md`). |
| R15-5 | Google SRE book, *Handling Overload* (sre.google/sre-book/handling-overload/) **[read]** | "it's almost equally expensive to reject a request that requires a simple RAM lookup" (rejection is not free). Adaptive client throttling: clients send until "`requests` is K times as large as `accepts`". Retry budgets: "A request will only be retried as long as this ratio is below 10%" and at most three attempts per request. "When a task is itself overloaded, it will reject requests of lower criticalities sooner." | Rejection paths are kept cheap and outside the worker pool: the connection cap answers from a dedicated thread with a canned response; the queue-full 503 is written by the intake thread. `Retry-After: 1` on every 503. Client-side retry budgets are recommended in `RUNBOOK.md` §2; criticality classes are not implemented (one class). |
| R15-6 | Kalibera & Jones, *Rigorous Benchmarking in Reasonable Time* (ISMM 2013) **[read, Phase 1.5 session start]** | Repeat at the level with the most variance (here: process executions, not iterations within one process) and report effect sizes with confidence intervals rather than single numbers. | Phase 1.5 comparisons alternate baseline/candidate *processes* (≥ 5 reps) and report a bootstrap 95 % CI of the ratio of medians (`PHASE1.5_PLAN.md` P-NI). |
| R15-7 | Rust unstable book, *sanitizer* (TSan) and the Miri README **[read, Phase 1.4; re-checked]** | TSan does not support atomic fences; Miri implements the C++20 memory model including fences and weak-memory emulation, and two aliasing models (Stacked Borrows, default; Tree Borrows, `-Zmiri-tree-borrows`). | R-12 triage: the oneshot TSan reports are checked with Miri and a fence-to-acquire-load substitution; the crossbeam-epoch report is checked under both aliasing models and against upstream branches (`CONCURRENCY.md` §7.2). |
| R15-8 | crossbeam git history (github.com/crossbeam-rs/crossbeam, cloned) **[read]** | `02fb08a6` "epoch: Fix stacked borrows violations" is on `main` only; `v0.8-next` (0.9.22 in preparation, 2026-12-10) carries #1355 and #1363 but not that fix. | R-15. |

# Phase 1.4 — Evidence ledger (2026-12-11)

**[read]** means the primary page was fetched and read in this session. For long pages the
first part was read verbatim and the rest comes from an extracted summary; those points are
marked *summary*. **[mem]** means background knowledge that was not re-read. Each row says what
NMM took from the source and where it is applied.

| # | Source | What it says (relevant part) | Applied to NMM |
|---|---|---|---|
| R14-1 | memmap2 0.9 `Mmap` docs (docs.rs) **[read]** | "All file-backed memory map constructors are marked unsafe because of the potential for Undefined Behavior (UB) using the map if the underlying file is subsequently modified, in or out of process." Mitigations such as file permissions, locks or unlinked files are "platform specific and limited". The map stays valid after the `File` is dropped. | The checkpoint SAFETY comment and I-IX2 now claim protection only against NMM's own writers: immutable unique names, never renamed over, written only by the single index writer, made read-only. External mutation is explicitly **not** covered (CONCURRENCY.md U1). `NMM_INDEX_NO_MMAP=1` is the escape hatch. Under Miri the heap path is used. |
| R14-2 | Loom 0.7 README and docs **[read]** | Loom permutes executions under the C11 memory model. "All sources of non-determinism must be via loom types." The recommended pattern is a `cfg(loom)` sync shim, run with `RUSTFLAGS="--cfg loom" cargo test --release`. A preemption bound of 2–3 catches most bugs. Relaxed orderings are not fully modelled, and the thread count is limited. | `nmm-index/src/sync.rs` shim. `PartCache<V>` was extracted so the **production** cache and budget code runs under Loom. Five models run at preemption bound 3, and each was shown to fail under a targeted mutation (`bench-results/p1.4/correctness/loom.txt`). Tantivy, the filesystem and `Arc`/`Weak` are not modelled. |
| R14-3 | Miri README **[read]** | Miri detects UB, out-of-bounds access, use-after-free, uninitialized reads, misalignment and data races. It cannot call foreign functions and supports only basic filesystem shims. Use `-Zmiri-disable-isolation` for filesystem tests, `cfg_attr(miri, ignore)`, and `-Zmiri-many-seeds`. | Miri runs over the pure-Rust modules (record, manifest, segment, fault, budget, cache, side parser on the heap path). zstd (C FFI), Tantivy and mmap are out of Miri's reach. Results and gaps are in PHASE1.4.md §C. |
| R14-4 | FoundationDB *Testing* (Simulation) **[read]** | Deterministic single-threaded simulation of the whole cluster. Determinism "allows perfect repeatability". It models drives filling up, reboots and network clogging. | NMM's models are seeded and replayable (`NMM_MODEL_FIRST_SEED`, `NMM_INDEX_MODEL_FIRST_SEED`). Faults are injected at named commit boundaries (`nmm_core::fault`). There is **no** whole-process deterministic scheduler, which is a gap: threads and the OS scheduler are real. |
| R14-5 | TigerBeetle blog, protocol-aware DST (2026-08-20) **[read]** | Check safety and liveness at each step. Inject storage faults. Compare state byte for byte. Cheap production checks turn a safety violation into an availability violation. | The index model compares against a fresh-rebuild oracle after every step. Liveness after an ambiguous commit was examined and found limited (FAILURE_MODEL R-5). Production keeps the structural checkpoint checks, which turn corruption into a replay. |
| R14-6 | Rust Fuzz Book (cargo-fuzz) **[read]** | Requires nightly. `cargo fuzz run T -- <libFuzzer flags>`, `cargo fuzz coverage`, structure-aware fuzzing via `Arbitrary`. | Seven targets in `fuzz/`, with differential oracles: streaming equals one-shot, encode/decode round trips, and `read_range` equals a slice of `read_fragment`. Seeds come from the real engine (`gen_seeds`). |
| R14-7 | RocksDB wiki *Block-Cache* **[read]** | `strict_capacity_limit=false`: the cache will "fail to respect its capacity limit and allow the insertion". `true`: it will "reject further insertion … and fail the read". Pinned usage is tracked separately. | `Budget` is strict. Pinned (evicted-but-held) partitions stay charged, and when only pinned bytes remain the request fails with `Busy` (HTTP 503). See RESOURCE_MODEL.md. |
| R14-8 | Rust unstable book, *sanitizer* **[read]** | ASan and TSan are supported on x86_64-unknown-linux-gnu. Combining them with `-Zbuild-std` is "strongly recommended". Under TSan, uninstrumented code causes false positives, and atomic fences are not supported. | ASan comes with libFuzzer (cargo-fuzz default). TSan runs use `-Zbuild-std`. The gate run also sets `CFLAGS=-fsanitize=thread`, which the `cc`-built zstd honours. The 8 reports are all in `oneshot` (fence-based synchronization) and are classified as false positives (PHASE1.4.md §C5). |
| R14-9 | SlateDB RFC 0026 (GC boundary, *draft*) **[read]** | "create-if-absent only protects against objects that currently exist". GC must make boundary ≥ i durable before deleting i, and the writer must observe boundary < i after its create succeeds. | Re-confirms the existing `gc/boundary` fence (Phase 1.2 L1). Checkpoint generations apply the same idea locally: only the writer deletes, and only files that are not the generation in use. |
| R14-10 | Cloudflare R2 *Conditional operations* (dateModified 2026-11-10) **[read]** | `If-None-Match: *` gives a create-only PUT. A failed condition returns 412. Conditions are evaluated at commit. ABA risk: once a key is deleted, a pending conditional create can succeed. After an ambiguous timeout, reconcile via `x-amz-meta-write-id`. Multipart conditions belong on `CompleteMultipartUpload`. | The S3 backend design is unchanged. The ambiguity row of FAILURE_MODEL.md cites this. **Real R2 was not tested**: no authorized credentials were provided (P1-E BLOCKED). |
| R14-11 | Linux cgroup v2 memory controller doc **[read; *summary*]** | `memory.current`, `memory.peak`, `memory.max`, `memory.high`. Page cache is charged to the cgroup that instantiated it. `memory.stat` splits anon, file and file_mapped. | The host exposes cgroup **v1** (`memory.max_usage_in_bytes`, `memory.stat` rss/cache/mapped_file). Peak memory in the budget runs is measured there. RESOURCE_MODEL.md §4 recommends `memory.max` or `memory.high` for a hard bound. |
| R14-12 | wrk2 README **[read]** | Constant-rate load (`-R`). Latency is measured from when "transmission should have occurred", which corrects coordinated omission. Example: 99 % at 6.04 ms uncorrected versus 1.27 s corrected. | `bench/p14/openloop.py` schedules requests on a fixed timeline and measures from the scheduled start. |
| R14-13 | fio documentation **[read; *summary*]** | `rw`, `bs`, `iodepth`, `ioengine`, `direct`, `numjobs`, `runtime`, `time_based`; `--output-format=json+`. | fio 3.36 (Ubuntu noble), installed after `apt-get update`. Device characterization runs fio (`bench/p14/fio.sh`), plus `bench/p14/ioprobe.py` for NMM's exact publication sequences (link plus directory fsync, rename plus directory fsync), which fio does not express (PHASE1.4.md §P1-B). |

---

# Phase 1.3 — Research ledger (2026-12-11)

Status tags as above: **[read]** = primary source fetched and read in this session (for long
pages, the first ~40k characters were read verbatim and the remainder came from an extracted
summary; such points are marked *summary*). **[mem]** = background knowledge, not re-read this
session. **[measured]** = NMM measurement (`bench-results/p1.3/`).

| # | Source | What it says (relevant part) | Applied to NMM |
|---|---|---|---|
| R13-1 | Tantivy `ARCHITECTURE.md` (docs.rs, v0.27) **[read]** | Segments are immutable. A `Searcher` "captures a snapshot of the index at one point of time" and holds a list of `SegmentReader`. With `MmapDirectory`, readers "require very little anonymous memory … loading an index is as fast as mmapping its files." | Measured: Tantivy open + reader creation is 0.4–1.0 ms per partition (`OpenProfile`). The 384–405 ms churn cost was **not** in Tantivy: 99 % was side-log replay (64–440 ms per namespace). The fix applies the same pattern to NMM's side table: an immutable, mmapped generation. |
| R13-2 | RocksDB wiki *Block-Cache* **[read]** | LRU and Clock caches are sharded with per-shard capacity. LRU "requires a locking mutex of the shard" because every read updates metadata. With `strict_capacity_limit=false`, pinned blocks can exceed capacity. A high-priority pool (index/filter blocks) gives scan resistance. HyperClockCache is described only as advanced. | Our cache has ≤ 64 entries and a hit costs one mutex acquire (~100 ns), so sharding is irrelevant at this scale. **Pinned-entry accounting** is adopted: evicted-but-held partitions stay alive (A5) and their memory is released when the last reader drops. `cache_stats` now reports heap bytes and mapped bytes. A byte-weighted capacity was **not** implemented (see ENGINEERING.md §B). |
| R13-3 | TinyLFU (Einziger, Friedman, Manes, arXiv 1512.00727) and the Caffeine *Efficiency* wiki **[read; details partly *summary*]** | Admission decides whether a new item is "worth admitting … at the expense of the eviction candidate" from a 4-bit CountMin sketch with periodic halving. The W-TinyLFU window (~1 %) protects bursts. "Even an LRU eviction policy enhanced with TinyLFU" matched the best results on most traces. Plain LRU loses on scans and skewed popularity. TinyLFU struggles on sparse bursts. | With checkpoints a miss costs 1.2–3.9 ms instead of 64–440 ms. Admission would only matter if misses were still expensive. Rejected for now as unnecessary complexity. Revisit when partitions number ≫ cache size and the miss cost is dominated by cold-disk I/O. |
| R13-4 | TigerBeetle *Safety* + `ARCHITECTURE.md` **[read; misdirected-write detail *summary*]** | Assumes the disk "will fail" (silent corruption, misdirected I/O). Fsync failures are "particularly hard" (fsyncgate), so it uses Direct I/O. Deterministic VOPR simulation is reproducible by seed. Blocks are immutable, checksummed and hash-chained, with checksums stored with the parent. Memory is allocated statically. | Checkpoints are checksummed and bound to the log by a hash of its tail. Differential tests are seeded. We do **not** adopt Direct I/O (index is derived state; the store already treats fsync failure as a failed commit). Static allocation is not adopted (would be a rewrite). |
| R13-5 | zstd API manual 1.5.7 (moved to meta.github.io) **[read; streaming part *summary*]** | Reuse one `ZSTD_DCtx` per thread ("allocate a context only once, and reuse it"). `ZSTD_decompressStream` output is bounded by `output.size`; stopping early is done by not calling again. | Phase 1.2's `decompress_prefix` already stops at the last needed byte. Reusable worker-local contexts are a Workstream D candidate. They were **not** evaluated this session (see PHASE1.3.md). |
| R13-6 | zstd seekable format spec **[read]** | Independent frames plus a skippable seek-table frame (8-byte entries: compressed size and decompressed size, optional XXH64-32). A seek decompresses at most one frame. Frames < 1 KB hurt ratio. | NMM's segment footer already holds per-chunk `(off, clen, ulen)`: an equivalent seek table. Grouped frames (Phase 1) are the "fewer, larger frames" end of the same trade-off. No change. |
| R13-7 | SlateDB RFC 0001 (manifest), 0004 (checkpoints), 0026 (GC boundary, *draft*) **[read; parts *summary*]** | CAS-numbered manifests; checkpoints are manifest-recorded references with expiry; writer epoch fencing; GC boundary files (`min_age` alone is insufficient). | Re-confirms Phase 1.2 L1 (our `gc/boundary` matches RFC 0026). No change. |
| R13-8 | rustc book, *Profile-guided optimization* **[read]** | Workflow is `-Cprofile-generate`, run, `llvm-profdata merge`, then `-Cprofile-use`. Use `--target` so RUSTFLAGS skip build scripts. Requires `llvm-tools-preview`. Sampling PGO needs unstable `-Z` flags. | Not run: `llvm-tools-preview` is not in the pinned minimal toolchain, and no hotspot targeted by PGO was the bottleneck after Workstream B. Recorded as an open experiment. |

Rejected or deferred approaches for Workstream B, with the evidence:
- **Bigger cache** — explicitly out of bounds. It also costs 1.2–1.7 GB RSS on this store.
- **Faster replay (custom hasher, pre-sized maps)** — replay is O(log) per open. Even 3× faster
  would leave ~150 ms for the largest namespace. Rejected in favour of O(1)-ish opens.
- **Heap-loading the checkpoint** (read into `Vec`) — keeps correctness but costs a full copy
  (85 MB for the largest namespace) and a matching RSS increase per open. Kept only as the
  fallback (`NMM_INDEX_NO_MMAP=1`, or when mapping fails).
- **Checking the full-body checksum on every open** — O(size) per open (85 MB) would bring back
  much of the cost being removed. Instead: structural validation, header checksum, log binding,
  explicit `Index::verify_checkpoints`, and verified delivery downstream (INVARIANTS I-IX3).

---

## 1. Lexical Retrieval, Block-Max WAND, Tantivy, Lucene, and SQLite FTS5

### Block-Max WAND & Lucene 8 (`From MAXSCORE to Block-Max Wand`, Grand, Muir, Ferenczi, Lin — ECIR 2020, PMCID: PMC7148045) **[read]**

- **URL:** `https://pmc.ncbi.nlm.nih.gov/articles/PMC7148045/`
- **Core findings:**
  - Ding & Suel (SIGIR 2011) introduced Block-Max WAND (BMW), storing per-block upper-bound impact scores so top-$k$ disjunctive queries can skip entire posting blocks that cannot beat the current $k$-th heap threshold.
  - Lucene 8.0 (March 2019) avoided fixing a single scoring function at index time by storing Pareto-optimal `(tf, dl)` (term frequency, document length) upper-bound pairs per block in skip lists (groups of 8, 64, 512, 4096 blocks), computing block-max BM25 bounds dynamically at query time.
  - Trade-offs reported:
    - Speedup vs exhaustive OR: ~3.2×–3.4× at $k=10$ on ClueWeb09b/ClueWeb12-B13 (96–127 ms vs 321–424 ms), shrinking to ~1.3×–1.5× at $k=1000$ (BMW degrades as $k$ grows because the threshold drops).
    - Indexing overhead: +5.7% to +7.6% indexing time to maintain block-max `(tf, dl)` metadata.
    - Exact total hit counts are no longer computed during BMW early termination.
- **Direct implication for NMM:**
  - In a **shared** Tantivy index with a `ns` field, intersecting a text query with `MUST ns:<value>` forces Tantivy to intersect against a dense namespace posting list, which destroys BMW skipping and degrades multi-namespace p95 latency as corpus size grows.
  - **Architectural decision (Phase 1.1):** Partition Tantivy indexes **per namespace** (`index/ns/<ns>/`) with a bounded LRU cache of open namespace readers (`IndexReader` + side table) and lazy loading. Every namespace query runs pure BMW over only that namespace's postings — eliminating the `ns` filter clause completely while also bounding memory when many namespaces exist.

### SQLite FTS5 (`https://sqlite.org/fts5.html`) **[read]**

- **Core findings:**
  - FTS5 supports **contentless** (`content=''`) and **external content** (`content='table'`, `content_rowid='id'`) virtual tables so the FTS5 index stores only inverted postings and avoids duplicating document text inside the FTS5 shadow tables (`%_content`).
  - `detail=none` or `detail=column` omits token position lists to shrink index size (sacrificing phrase/NEAR queries); default `detail=full` stores positions.
  - Built-in `bm25()` auxiliary function ranks rows (more negative = better match; `ORDER BY bm25(f)` or `ORDER BY rank`). Note: FTS5 does **not** implement Block-Max WAND; `ORDER BY bm25(f) LIMIT k` evaluates all matching documents for the query before sorting.
  - External content tables require application/trigger maintenance to stay consistent with the backing table; otherwise query results are undefined.
- **Direct implication for NMM:**
  - Phase 0's FTS5 baseline stored full text inside FTS5 (`92%` of logical size). A fair competitive comparison in Phase 1.1 MUST compare NMM against **both** default FTS5 and **external-content FTS5** (and standalone Tantivy with equivalent tokenization/BM25/fragmentation), separating Tantivy's BMW advantage from NMM's CAS + fragment-dedup + per-namespace routing architecture.

---

## 2. Storage Engines, Compaction, Checkpoints, and GC Fencing

### RocksDB Tuning Guide (`https://github.com/facebook/rocksdb/wiki/RocksDB-Tuning-Guide/1ccfa82febba5ec0d6f21fda3eb5ac9e918e4b37`) **[read]**

- **Core findings:**
  - Storage engines trade off **Write Amplification (WA)**, **Read Amplification (RA)**, and **Space Amplification (SA)**.
  - Leveled compaction bounds SA (~1.14×) at the cost of high WA (~10×–33× across 4 levels); universal compaction lowers WA at the cost of temporary 2× SA during full compaction.
  - Sharding data across independent instances bounds temporary compaction space amplification to $N/S$ (for $N$ concurrent compactions across $S$ shards).
  - Uncompressed block cache + OS page cache (compressed blocks) complement each other; sharded caches reduce mutex contention.
- **Direct implication for NMM:**
  - Unlike an LSM key-value store, NMM's CAS chunks are immutable and content-addressed, so normal appends have **~1.0× write amplification** (no L0→L1→Ln rewrites).
  - Compaction in NMM is only needed when **retention policies expire deleted/superseded versions** or many tiny segments accumulate. A Borg-style **conditional forward compaction** (rewriting only sparse segments above a dead-byte threshold, copying live chunks verbatim without re-decompressing/re-compressing unless re-grouping) keeps WA minimal and avoids rewriting dense segments.

### SlateDB Garbage Collection (`https://slatedb.io/docs/design/gc/`) & RFC 0004 Checkpoints (`https://slatedb.io/rfcs/0004-checkpoints/`) **[read]**

- **Core findings:**
  - **GC Boundary Files (RFC 0026, summarized in GC docs):** Before deleting old sequenced metadata (manifests), GC advances a durable boundary file. Metadata writers check this boundary *after* `create_if_absent`. Without it, a stalled writer suspended longer than `min_age` can wake up and re-create a manifest sequence number that GC already deleted, receiving a false `200 OK` from `If-None-Match: *`.
  - **Checkpoints (RFC 0004):** Long-lived readers and clones pin a manifest ID via a durable checkpoint entry in the manifest with an optional TTL (`checkpoint_expire_time_s`). GC computes the union of SSTs referenced by the latest manifest **and** all unexpired checkpoints before deleting any SST.
  - **Compaction safety:** Before replacing input SSTs in a manifest update, the compactor pins a short-lived checkpoint so concurrent readers using the previous manifest do not hit 404s during GC.
- **Direct implication for NMM:**
  - Phase 1 implemented `gc/boundary-<seq>` for manifest fencing and orphan-segment GC, but had **no version compaction** and **no reader/snapshot pinning** for compacted-away segments.
  - In Phase 1.1, **retention-aware compaction** MUST:
    1. Never drop any object version reachable from any named snapshot (`snapshots`), any pinned reader/checkpoint, or within the retention policy (`keep_versions` / `keep_since_ms`).
    2. Never delete a superseded segment during compaction itself; instead publish a new manifest referencing the compacted segments (and omitting dead segments), leaving old segments as unreferenced until `gc` reclaims them after the grace period (protecting active readers).
    3. Allow `refresh()` to handle compacted manifests (where `m.segments` is no longer a strict append-only prefix of the previous manifest) by reloading the catalog cleanly.

---

## 3. Content-Addressed Backup & Versioned Pack Formats

### Restic Repository Format v2 (`https://restic.readthedocs.io/en/stable/100_references.html`) **[read]**

- **Core findings:**
  - Content-addressed SHA-256 blobs packed into immutable pack files (`EncryptedBlob1 || ... || EncryptedBlobN || EncryptedHeader || Header_Length`).
  - Rabin-fingerprint CDC with a random per-repo polynomial (min 512 KiB, avg 1 MiB, max 8 MiB — files < 512 KiB are not split).
  - Repo v2 adds zstd compression per blob; data and tree blobs are stored in separate packs.
  - Separate `index/` JSON files (≤8 MiB each, zstd-compressed, listing `packs` and `supersedes`) allow O(index files) startup instead of reading every pack header.
  - Write ordering invariant: packs → indexes → snapshots; prune requires an exclusive lock and updates indexes before deleting packs.
- **Comparison with NMM:**
  - Restic's 1 MiB average chunk size is tuned for large backup files, not small AI agent files/trajectories (typically 5–100 KiB). NMM's 16–64 KiB FastCDC + per-namespace grouped frames targets fine-grained dedup and cross-object compression.
  - Restic encrypts everything with AES-256-CTR + Poly1305-AES (mandatory crypto overhead); NMM focuses on tenant-keyed BLAKE3 integrity + isolation (no encryption-at-rest yet — must be explicitly noted in competitive comparisons).

### BorgBackup 1.4 Internals (`https://borgbackup.readthedocs.io/en/stable/internals/data-structures.html`) **[read]**

- **Core findings:**
  - Append-only numbered segments (~500 MB) with `PUT`/`DELETE`/`COMMIT` log entries; CRC32 per entry.
  - Buzhash CDC (default min 512 KiB, avg 2 MiB, max 8 MiB; seed per repo).
  - **Conditional forward compaction (`borg compact`):** Tracks per-segment sparsity `(seg_id -> sparse_bytes)` and reference counts in `hints.N`. Only compacts segments exceeding a sparsity threshold, reading current entries into new segments, committing, then deleting old segments.
  - Memory model: open-addressed `HashIndex` (~40 B/chunk repo index + ~44 B/chunk chunks cache + files cache).
- **Comparison with NMM:**
  - Borg's conditional sparsity-threshold compaction is directly applicable to NMM's segment compaction: skip dense segments with low dead-byte ratio to avoid write amplification.
  - Borg relies on local/SSH POSIX filesystem locks (`lock.exclusive` directory rename) and is not object-storage-native.

### Git Packfiles (`https://git-scm.com/docs/gitformat-pack`) **[read]**

- **Core findings:**
  - Packfiles (`PACK` v2) store objects with zlib compression plus **delta chains** (`OBJ_OFS_DELTA` / `OBJ_REF_DELTA`), using COPY (from base) and ADD (literal) instructions.
  - Objects are sorted by type, path/name heuristic, and size so similar versions land within a sliding delta window (`pack.window`, default 10, depth default 50).
  - `.idx` v2 separates sorted OIDs from offsets and CRC32s for cache-friendly binary search and verbatim pack-to-pack copying without re-decompressing.
  - Multi-pack-index (`MIDX`) consolidates lookup across multiple packs; **cruft packs** (`.mtimes`) isolate unreachable objects during grace periods without inode explosion.
- **Comparison with NMM:**
  - Git's `OFS_DELTA` achieves extreme compression on versioned text/code history by exploiting cross-object similarity *beyond* CDC boundaries, at the cost of sequential delta-chain reconstruction (up to depth 50) and expensive offline `git gc`/repacking.
  - NMM's grouped frames achieve a similar cross-object compression win on-the-fly during ingest (zero repack latency, O(1) frame decode instead of depth-50 delta chains), while preserving chunk-level dedup.

### Xet Protocol v1.1.0 (read in Phase 0) **[read]**

- Gearhash CDC (min 8 KiB, target 64 KiB, max 128 KiB), keyed BLAKE3, 64 MiB Xorbs with LZ4 / BG4+LZ4, shard metadata for reconstruction.
- Optimizes for ML model/tensor throughput (LZ4) rather than text-heavy trajectory compression or lexical retrieval.

---

## 4. Compression, Seekable Frames, Dictionaries, and VCDIFF

### Zstandard Seekable Format (`https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md`) **[read]**

- **Core findings:**
  - Splits data into independent zstd frames followed by a skippable frame (`0x184D2A5E`) containing a seek table (`Compressed_Size`, `Decompressed_Size`, optional XXH64 checksum) and 9-byte footer (`0x8F92EAB1`).
  - Allows random access to any frame with O(1) seek table lookup, trading compression ratio (smaller frame = less cross-frame context) against random-read amplification (larger frame = more bytes decoded per read).
- **Direct implication for NMM:**
  - NMM's segment format with `Codec::ZstdGroup` is a content-addressed generalization of zstd seekable frames: each group frame holds multiple consecutive chunks, and the segment footer acts as the seek table (mapping `chunk_id -> (off, clen, inner, ulen, flen)`).
  - **Key Phase 1.1 hypothesis for trajectory compression:** In Phase 1, `put_batch` grouped chunks strictly in **directory/input order** and capped `group_bytes` at 4 MiB with zstd-9 (24.9× on SWE-agent trajectories). Can **content-aware grouping** (e.g., sorting/clustering trajectories by similarity or task prefix, or applying reversible structural preprocessing / event-level deduplication before grouping, or larger window / LDM / shared dictionary for small frames) push real trajectory compression substantially higher (toward 50×) while preserving byte-exact reconstruction and fast random access? We will test this empirically on both SWE-agent trajectories and an independent held-out real dataset!

### VCDIFF — RFC 3284 (`https://www.hjp.at/doc/rfc/rfc3284.html`) **[read]**

- **Core findings:**
  - Standardizes portable delta encoding (`ADD`, `COPY`, `RUN` instructions) over a `(source_window || target_window)` superstring with `near` (circular) and `same` (hash) address caches and a 256-entry instruction code table.
  - Separating unmatched data, instructions, and copy addresses into three streams allows optional secondary entropy coding.
  - Performance on GCC tarballs: raw 55.8 MB → gzip 13.0 MB → VCDIFF delta 101 KB (when aligned) or 1.25 MB with content-based window selection (`Vcdiff-dcw`) when files are rearranged.
- **Direct implication for NMM:**
  - Delta encoding (VCDIFF or zstd-with-raw-prefix-dictionary `ZSTD_compress_usingDict` / `ZSTD_CCtx_refPrefix`) is ideal when trajectories are stored as **incremental step snapshots** (prefix-growing histories) or **sibling trajectories of the same task** (shared system prompt + repo context).
  - Crucially, **bounded delta chains (depth = 1)** against a base chunk/object avoid Git's depth-50 read amplification while capturing cross-file redundancy even across separate commits (where grouped frames cannot merge chunks already committed in earlier transactions!).

---

## 5. Crash Consistency & Deterministic Power-Loss Testing

### CrashMonkey & ACE (`Finding Crash-Consistency Bugs with Bounded Black-Box Crash Testing`, Mohan et al., OSDI 2018, arXiv:1810.02904) **[read]**

- **Core findings:**
  - Study of 5 years of Linux filesystem crash-consistency bugs showed: (a) most bugs reproduce with tiny workloads (≤3 filesystem ops), and (b) **all** reported bugs occurred on crashes after `fsync()`-related calls (e.g. missing directory `fsync`, broken rename atomicity, lost persisted files).
  - Bounded Black-Box Crash Testing (B3) systematically intercepts block/FS operations between `fsync` barriers and replays every subset/reordering of unsynced operations (power-loss images), checking recovery invariants on each crash state.
- **Direct implication for NMM:**
  - Phase 1 only tested `SIGKILL` (process termination — where the OS page cache survives!).
  - In Phase 1.1, we must build a **deterministic simulated power-loss backend** (`PowerLossBackend` in `nmm-core`) that models a volatile write buffer + durable disk layer:
    - Records every write, rename, hard-link, and delete as **unsynced** until an explicit `fsync(file)` or `fsync(dir)` barrier flushes them.
    - Generates deterministic crash images at every barrier boundary: dropping arbitrary subsets of unsynced writes, truncating/tearing unsynced files, dropping unsynced directory entries (rename/link), and reordering unsynced operations.
    - Verifies invariants D1 (every acknowledged commit survives intact) and D2 (unacknowledged commits are atomic all-or-nothing, zero corruption on `Store::open` + `verify(true)`).
    - Explicitly distinguishes: (1) process termination (`SIGKILL`), (2) simulated power-loss (`PowerLossBackend` unsynced-drop/reorder/tear), (3) physical power loss (hardware-level, unverified on cloud VM), and (4) remote object-storage durability.

---

## 6. Remote Object Storage Conditional-Write Semantics

### Cloudflare R2 Conditional Operations (`https://developers.cloudflare.com/r2/api/s3/conditional-operations/`) **[read]**

- **Core findings:**
  - Supports `If-None-Match: *` and `If-Match` on `PutObject`, `CreateMultipartUpload`, and `CompleteMultipartUpload`.
  - Evaluated atomically against committed bucket state; competing `If-None-Match: *` writes serialize so at most one succeeds while the object exists; others receive `412 PreconditionFailed`.
  - **Critical pitfalls documented by Cloudflare:**
    1. `If-None-Match: *` on `CreateMultipartUpload` only checks at initiation and is NOT re-evaluated at completion; create-only multipart semantics MUST send `If-None-Match: *` on `CompleteMultipartUpload`.
    2. A `412` on `CompleteMultipartUpload` automatically aborts the upload and discards parts (subsequent requests return `404 NoSuchUpload`).
    3. `409 ObjectLockedByBucketPolicy` is NOT a condition failure (and does not abort multipart uploads).
    4. **Ambiguous write reconciliation:** Attach a unique `x-amz-meta-write-id: <UUID>` on `PutObject` (or `CreateMultipartUpload`). On timeout/5xx/disconnect, retry with `If-None-Match: *` and the same `x-amz-meta-write-id`. On `412`, issue `HeadObject` (or `GetObject`) and compare `x-amz-meta-write-id` (or content). If `404` is returned after a `412`, the object was deleted and the original in-flight request may still commit!
- **Audit findings on NMM's Phase 1 `s3.rs`:**
  1. `s3.rs` did not attach `x-amz-meta-write-id` on conditional `PutObject`.
  2. `s3.rs` treated `409` identically to `412` on `create_if_absent`; on R2 `409` can mean `ObjectLockedByBucketPolicy` (though on AWS S3 `409 ConditionalRequestConflict` occurs during concurrent conditional writes — we should inspect the XML `<Code>` or handle `409` carefully!).
  3. `s3.rs` `create_if_absent` line 342 had a bug in the `injected` lost-response path (`Ok(r.status == 200 || cur == data)`) where `r.status == 200` bypassed the `cur == data` check, and did not handle `404` on read-back gracefully.
  4. `put_file` did a full `std::fs::read(staged)` into RAM even for multipart uploads (unbounded memory for large segments if `segment_target` is raised) and did not check `404 NoSuchUpload` reconciliation on ambiguous `CompleteMultipartUpload`.

### AWS S3 Conditional Writes (`https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html`) **[read]**

- **Core findings:**
  - AWS S3 supports `If-None-Match: *` (and `If-Match` with ETag) on `PutObject` and `CompleteMultipartUpload` across general-purpose and directory buckets.
  - Concurrent conditional writes to the same key can return `412 PreconditionFailed` or `409 ConditionalRequestConflict` (if two conditional writes race simultaneously).

---

## 7. Information Retrieval Evaluation & LongMemEval

### LongMemEval (`Benchmarking Chat Assistants on Long-Term Interactive Memory`, Wu et al., ICLR 2025, arXiv:2410.10813) **[read]**

- **Core findings:**
  - 500 questions across 5 long-term memory abilities: information extraction, multi-session reasoning, temporal reasoning, knowledge updates, and abstention (30 abstention questions excluded from retrieval recall).
  - Decomposes long-term memory into indexing, retrieval, and reading; demonstrates that **session decomposition** (finer value granularity than whole sessions) and key/query expansion significantly improve recall and downstream QA accuracy.
- **Direct implication for NMM:**
  - Phase 0 compared NMM's fragment-level BM25 only against a **whole-session** BM25 baseline.
  - In Phase 1.1, we must also compare against a **stronger fragment-level / turn-level BM25 baseline** (e.g. fixed-window or turn-level BM25 and standalone Tantivy) at identical token budgets, and explicitly verify **citation correctness** (every returned `nmm://...#bytes=a-b&root=...` reference re-fetches exact bytes matching the store and root hash).

---

# Phase 1.2 — Evidence Ledger (2026-12-11)

Each row links a technique to its primary source and to the NMM measurement that accepted or
rejected it. "Read" means the primary source was fetched and read in Phase 1.2; numbers in the
last column are NMM's own measurements (raw files under `bench-results/p1.2/`).

| # | Technique / question | Primary source (read) | What the source says | NMM measurement & decision |
| --- | --- | --- | --- | --- |
| L1 | GC fencing of stale writers | SlateDB RFC 0026 `rfcs/0026-garbage-collector-boundary.md` (draft) | Inclusive, monotonic boundary; GC durably raises it to ≥ i before deleting id i; a writer reports success for id i only after observing boundary < i; "increase `min_age`" alone rejected as a fix; boundary reads must bypass caches. | NMM's `gc/boundary` (Phase 1.1) matches the two invariants. Phase 1.2 found a *different* gap the RFC does not cover: segment age was measured from segment mtime, not from manifest supersession (A4, `AUDIT.md`). Fixed; regression test `gc_grace_counts_from_supersession_not_segment_age`. |
| L2 | Random access in compressed data | zstd `contrib/seekable_format` spec v0.1.0 | Independent frames + skippable seek table (8–12 B/entry, 9 B footer); a range read decodes whole frames; no frame-size guidance. | NMM already stores independent frames with an offset table in the segment. Phase 1.2 adds *prefix* decoding (stop at the last needed byte, `codec::decompress_prefix`) which the seekable format does not do: fetch stage 295 → 246 µs (source), grouped trajs text p95 6.49 → 4.47 ms (single runs; formal reps in `BENCHMARKS.md`). Verification kept: delivered bytes are checked against the fragment BLAKE3, fallback to whole-chunk content-ID verification. |
| L3 | Global BM25 across partitions | Tantivy 0.27 `Bm25StatisticsProvider`, `Searcher::search_with_statistics_provider` | Provider supplies `total_num_tokens(field)`, `total_num_docs()`, `doc_freq(term)`; used to "adjust the statistics used in computing BM25 scores". | Used to define cross-namespace ranking: BM25 with statistics summed over the selected partitions = BM25 over the union. Exact top-k by watermark merge. Tested against a reference namespace holding the union (`cross_namespace_search_is_global_bm25_over_the_union`). |
| L4 | Chunk → block grouping | Hugging Face Xet, "From Chunks to Blocks" (2025-02-12) | ~64 KB chunks bundled after dedup into blocks ≤ 64 MB (≈1000× fewer CAS entries); 0.1 % "key chunks" for a global dedup index. Compression not described. | NMM grouped frames (`ZstdGroup`, 4 MiB) are the same idea applied to compression context. 24.86× on trajs reproduced exactly. Larger groups raise read cost (fetch decodes up to the needed byte of a 4 MiB frame). |
| L5 | Content-defined chunking speed | FastCDC, USENIX ATC'16 | ~10× Rabin, ~3× Gear/AE, near-Rabin dedup; cut-point skipping + normalized chunking. | NMM uses FastCDC (64 KiB avg). Share of ingest CPU: see the Workstream A profile in `BENCHMARKS.md`. |
| L6 | Trained dictionaries vs grouping (H-B1) | zstd dictionary training (ZDICT, `zstd --train`) | Dictionaries help small independent inputs. | **Rejected.** Held-out ratio of best dictionary (112 KiB) per 64 KiB chunk vs grouped 4 MiB frames: 11.17× vs 25.01× on trajs_extra (0.45), 6.64× vs 7.35× on swesmith (0.90). Acceptance (≥ 0.8 on both) failed. `bench-results/p1.2/dict-vs-group.json`. |
| L7 | Small-write latency over TCP | RFC 896 (Nagle), RFC 1122 §4.2.3.2 (delayed ACK) | Nagle holds a small segment until outstanding data is ACKed; receivers may delay ACKs (≤ 500 ms, typically 40 ms on Linux). | tiny_http writes headers and body separately → every keep-alive response waited ~40 ms. TCP_NODELAY: source HTTP p95 44.0 → 1.48 ms. |
| L8 | Exactness of top-k with smaller candidate pools | Block-Max WAND (Ding & Suel 2011; Grand et al. ECIR 2020) | BMW is exact for the requested k; ties at the k boundary are broken by doc order. | A smaller initial k (k + slack) changed equal-score boundary choices in 4/4000 tuning hit lists → **rejected**, Phase 1.1 `(4k).max(16)` kept (`REGRESSIONS.md`). |

Not yet acted on (documented, no measurement): VCDIFF/Git-pack deltas for repository history
(history ratio is already dominated by exact-chunk dedup), RocksDB pipelined writes (see Workstream A profile), CrashMonkey/ACE-style bounded workload enumeration
(Phase 1.2 uses fault injection at every I/O boundary plus a randomized reference model instead).
