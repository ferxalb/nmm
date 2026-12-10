# NMM — Primary-Source Research (Phase 0 + Phase 1.1)

Status legend:
- **[read]** = primary source fetched and read directly during Phase 0 or Phase 1.1 (2026-12-10).
- **[measured]** = independently measured by NMM's own reproducible benchmarks (see `BENCHMARKS.md` and `PHASE1.1.md`).
- Vendor claims are explicitly labelled *vendor claim* and never treated as verified.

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
