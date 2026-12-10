# NMM — Research Notes (Phase 0)

Status legend: **[read]** = primary source read during this phase (2026-12-10) by fetching the page;
**[mem]** = background knowledge not re-verified in this phase (treat as unverified);
**[measured]** = reproduced by NMM's own experiments (see BENCHMARKS.md).
Vendor claims are always labelled *vendor claim*. Nothing below is an independent reproduction
unless marked [measured].

## 1. Content-defined chunking

### FastCDC (Xia et al., USENIX ATC '16) [read: abstract page]
- Gear-based rolling hash; three techniques: simplified hash judgment, skipping sub-minimum
  cut-points, normalized chunking (chunk-size distribution concentrated in a small region to
  recover the dedup ratio lost by cut-point skipping).
- *Paper claim:* ~10x faster than best open-source Rabin CDC, ~3x faster than Gear/AE CDC, with
  nearly the same dedup ratio as Rabin.
- [mem] 2020 TPDS extension adds "rolling two bytes" per iteration; the `fastcdc` Rust crate's
  `v2020` module implements it. NMM uses `fastcdc` v2020 (established component) rather than a
  custom chunker; see EXPERIMENTS.md E1 for the chunker ablation.

### Xet (Hugging Face storage protocol, spec v1.1.0) [read: index, chunking, hashing, xorb, shard, deduplication, file-reconstruction]
- Chunking: Gearhash CDC, target ~64 KiB, MIN 8 KiB, MAX 128 KiB, `MASK = 0xFFFF000000000000`,
  `h = (h << 1) + TABLE[b]`, cut-point tests skipped below MIN.
- Hashing: all 32-byte BLAKE3 *keyed* hashes. Chunk hash keyed with a constant DATA_KEY; xorb hash
  = Merkle root over `"{hash:x} : {size}\n"` lines keyed with INTERNAL_NODE_KEY; file hash = keyed
  hash of the Merkle root; per-term verification hash over concatenated chunk hashes.
- Xorb (pack): ≤ 8192 chunks, SHOULD ≤ 64 MiB; sequence of `[8-byte header][compressed chunk]`,
  **no footer**. Header: version(1) | compressed size(3, LE) | scheme(1) | uncompressed size(3, LE).
  Schemes: None, LZ4 frame, ByteGrouping4+LZ4 (BG4 for float tensors, chosen by a KL-divergence
  predictor over per-byte-position popcount distributions). Chunk stored raw if compression does
  not help.
- Shards (metadata): file reconstruction terms `(xorb hash, [chunk_start, chunk_end))` + CAS chunk
  tables; global-dedup responses HMAC chunk hashes with a per-shard key and expire.
- Dedup: three tiers (session memory → cached local shards → global API). Global queries only for
  the first chunk of a file or chunks where `last8(hash) % 1024 == 0` (≈ every 4 MB). Anti-
  fragmentation: keep dedup runs together (e.g. ≥ 8 chunks or ≥ 1 MB contiguous).
- Reconstruction: ordered terms, range reads per term, coalesce adjacent ranges; average term
  target 8 chunks. Byte sub-ranges trim first/last term.
- No throughput/latency numbers are given in the spec.

**Implications for NMM.**
1. Keyed BLAKE3 chunk IDs are the right primitive. NMM goes further: the key is **per tenant**
   (random 32-byte key generated at `nmm init`), so identical content in two tenants has unrelated
   IDs. This prevents cross-tenant "confirmation of file" dedup side channels by construction,
   instead of via HMAC-protected responses.
2. Xorbs have no footer index; locating a chunk requires the shard. NMM packs carry a
   self-describing footer index (plus per-frame header) so a pack is independently verifiable and
   randomly addressable with exactly two reads (footer, frame) or one read when the footer is cached.
3. Xet compresses per chunk with LZ4 (speed over ratio). For text-heavy agent workloads zstd with
   per-tenant trained dictionaries is the hypothesis to test (E2).
4. BG4 byte-grouping is a cheap, measurable win for float tensors; tested as an adaptive transform (E2c).

## 2. Hashing — BLAKE3 [read: README]
- Merkle tree internally → parallel across SIMD lanes and threads; SSE2/SSE4.1/AVX2/AVX-512/NEON
  with runtime detection. README claims "much faster than MD5, SHA-1, SHA-2, SHA-3, BLAKE2"; no
  GB/s figure in README text (chart only). [mem] 1024-byte internal chunk size.
- NMM measures BLAKE3 throughput on the test host itself (BENCHMARKS.md) instead of quoting.

## 3. Compression — Zstandard [read: README]
- *README table (lzbench, Silesia, i7-9700K @4.9 GHz, zstd 1.5.7):* zstd -1: ratio 2.896,
  510 MB/s compress, 1550 MB/s decompress; lz4 1.10: 2.101, 675 MB/s, 3850 MB/s.
- Dictionaries: large gains on small data, "mostly effective in the first few KB"; no universal
  dictionary. → relevant because NMM compresses small independent frames for random access.
- [mem] contrib/seekable_format: a zstd stream of independent frames + a skippable-frame seek table.
  NMM's pack is conceptually the same (independent frames + seek table) but the table is keyed by
  content hash, not only by offset.

## 4. Lexical search — Tantivy [read: README]
- BM25, incremental + multithreaded indexing, mmap directory, SIMD postings compression, fast
  fields, compressed doc store, phrase queries; startup < 10 ms (*project claim*); "~2x faster than
  Lucene" (*project claim*). Immutable segments; updates = delete + reindex; visibility after commit
  + reader reload.
- NMM decision: use Tantivy as the inverted-index engine rather than writing one; do **not** use its
  doc store for text (the text already lives compressed in the CAS — storing it twice is pure index
  amplification). Measured in E5.

## 5. Object-storage-native databases

### turbopuffer [read: /docs/architecture, /docs/guarantees] — all *vendor claims*
- Per-namespace WAL on object storage; "If a write returns successfully, data is guaranteed to be
  durably written to object storage." Group commit ≤ 1 WAL entry/namespace/s; write p50 165 ms for
  500 kB. Indexing asynchronous; unindexed WAL tail searched exhaustively (so reads stay strongly
  consistent).
- Concurrency control fully delegated to object storage ("CAS commit point"; no consensus plane).
- Cache: memory + NVMe. Cold query p50 874 ms / 1M docs; warm p50 14 ms / 1M docs. S3 GET p50 63 ms.
- Prioritises consistency over availability when object storage is unreachable.

### SlateDB [read: home, design overview/consistency/writes/caching, tuning]
- Embedded LSM on object storage, single writer fenced through a manifest protocol (homepage says
  formally verified). Writes ack'd from memory; durability only after `await_durable()` / flush.
- Vendor latency table: S3 Standard write 50–100 ms, S3 Express 5–10 ms; cached reads < 1 ms;
  misses 50–100 ms. S3 limits 3,500 PUT/s and 5,500 GET/s per prefix.

### Quickwit [read: architecture v0.9]
- Immutable "splits" (inverted index + columnar fast fields + doc store) + per-split `hotcache`
  allowing a split to be opened on S3 in ~60 ms (*vendor claim*). Metastore in PostgreSQL (clustered)
  or a file on S3 (single node). Stateless searchers with rendezvous hashing for cache affinity.

**Implications for NMM.**
- The durable state of NMM is a set of immutable objects (packs, commit logs, index snapshots)
  plus a **monotonic sequence of manifests published with create-if-absent** — the common pattern
  of turbopuffer/SlateDB/Delta-style tables. This gives single-writer fencing for free: two writers
  racing to create `manifest/<N+1>` cannot both succeed.
- Durability is acknowledged at the manifest publish, never earlier (SlateDB's default in-memory
  ack is explicitly rejected for NMM's `put`).
- Indexes are derived state with an explicit freshness watermark (the manifest sequence they
  reflect), like turbopuffer's async indexing; the unindexed tail is reported to the caller.
- The 60 ms hotcache idea maps to keeping pack footers + manifest + index metadata on local NVMe.

## 6. Object store API — `object_store` crate [read: README, docs.rs PutMode, LocalFileSystem]
- `PutMode::Overwrite | Create (AlreadyExists if present) | Update(version) (Precondition error)`.
- LocalFileSystem: `with_fsync` **disabled by default** → for NMM's local backend we do our own
  temp-file + fsync + rename + directory fsync rather than relying on it.
- Backend support for conditional put on S3/R2 was not confirmed from the pages read; [mem] AWS S3
  added `If-None-Match: *` on PutObject in Aug 2024 and R2 supports conditional PUT. Must be verified
  against the real services before Phase 1 (tracked as risk R3).

## 7. Crash-consistency methodology — SQLite [read: testing.html §3–4]
- Crash testing in simulation: a VFS that reorders/corrupts unsynced writes, child process crashes
  mid-write, parent checks atomicity + `integrity_check`.
- I/O-error and OOM injection by sliding a failure point across every I/O operation.
- Continuous fuzzing (OSS-Fuzz, dbsqlfuzz ~0.5–1 billion mutations/day).
- **Adopted for NMM:** a fault-injecting backend that fails the N-th write/fsync/rename (sliding N
  over every I/O of an operation), simulated ENOSPC, real `SIGKILL` of a child process during
  ingestion followed by recovery + full verify, and corruption injection (bit flips) in every file
  type. Property tests for format parsers on arbitrary bytes (no panics, bounded allocation).

## 8. Agent memory

### AgentFS (Turso) [read: README, SPEC v0.4]
- Everything in one SQLite DB: inode/dentry FS tables with `fs_data(ino, chunk_index, data)` fixed
  4 KiB chunks (no dedup, no compression), a JSON KV table, an insert-only `tool_calls` audit table;
  snapshots = file copy. Beta.
- **Gap NMM targets:** fixed-size chunks and full-file-copy snapshots mean no dedup across versions
  and O(size) snapshots. NMM snapshots are O(1) (a manifest pointer) and versions share chunks.

### LongMemEval (Wu et al., ICLR 2025) [read: README]
- 500 questions; 5 abilities: information extraction, multi-session reasoning, knowledge updates,
  temporal reasoning, abstention. `longmemeval_s` ≈ 115k tokens (~40–50 sessions) per question;
  `longmemeval_m` ≈ 500 sessions. Retrieval metrics: session- and turn-level recall from
  `answer_session_ids` / `has_answer`; 30 abstention questions excluded from retrieval eval.
- Index-expansion variants (session summaries, keyphrases, user facts) and time-aware query
  expansion; paper used session granularity.
- **Used in NMM** as the retrieval-quality benchmark (E6): deterministic lexical retrieval with no
  LLM, recall@k at session level, plus tokens delivered vs. full-haystack tokens.

## 9. Open questions carried into experiments
1. Chunk size for mixed agent workloads: 64 KiB (Xet) vs 16 KiB — dedup gain vs metadata cost.
2. Per-chunk zstd vs per-chunk zstd+dictionary vs multi-chunk frames: ratio vs random-access cost.
3. Can a content-defined *fragment* layer (line-level CDC) make the search index deduplicate across
   versions the way chunk storage does?
4. How much of "warm retrieval latency" is index vs. range-read + decompress?

## 10. Findings reproduced or refuted by NMM's own measurements [measured]

See BENCHMARKS.md for raw numbers; this section links claims above to what we observed.

| claim / assumption | source | our measurement (4 vCPU Xeon 2.3 GHz) |
|---|---|---|
| FastCDC is fast enough not to matter | FastCDC paper | 1.7 GB/s/core (v2020, `fastcdc` crate). Not negligible: it is the next serial limit after compression (B1) |
| BLAKE3 ≫ SHA-2 | BLAKE3 README | 3.4–5.8 GB/s/core keyed per 64 KiB chunk / contiguous; 15–16 GB/s on 4 threads. Hashing is ≤ 10% of ingest CPU |
| zstd -1 ≈ 510 MB/s, ratio 2.9 on Silesia | zstd README | 760 MB/s on 4 threads per 64 KiB chunk (text-like), level 3 697 MB/s. Decode 1.1 GB/s/core, 5.3 GB/s on 4 threads |
| dictionaries help small data | zstd README | +43% ratio at 16 KiB chunks of agent trajectories; ~0% at 64 KiB on JSON/logs. Confirmed |
| Xet: 64 KiB chunks, LZ4, BG4 for tensors | Xet spec | 64 KiB is a good default for files/history but 3.7x worse than 4 KiB on agent trajectories; BG4 gives +4% on bf16 (1.276 → 1.328x) |
| a fine-tune shares little with its base | (common knowledge) | SmolLM2-135M base vs Instruct: 1.00x dedup. Confirmed |
| text need not be stored in the index | NMM design | index = 15% of logical vs FTS5 = 92% (text inside) on source |
| object-store manifest CAS gives single-writer fencing | turbopuffer/SlateDB docs | confirmed locally (exclusive `link()`); **not yet on R2/S3** |
| LongMemEval: fine-grained retrieval keys help | LongMemEval README/paper | fragment granularity ≈ session BM25 on session recall, +44% evidence at 1k tokens |
