# NMM — History Tracker

## Rule: what this file is (and is not)

**History Tracker ≠ Changelog.**

| | Changelog | History Tracker (this file) |
|---|---|---|
| Question it answers | *What* changed in the product, per release? | *How and why* did we get here: what did we believe, test, get wrong, and learn? |
| Audience | users of a release | future engineers and researchers continuing the work |
| Unit | a shipped change | an investigation event: question, hypothesis, evidence, decision, error, dead end, limitation |
| Includes failures? | rarely | **always**: mistakes, wrong numbers, rejected ideas and open problems are the most valuable entries |
| Ordering | by version | chronological, by session |

### Rules for writing entries

1. **Append only.** Never rewrite or delete a past entry. If an entry turns out to be wrong,
   add a new entry that corrects it and references the old one by ID (e.g. "supersedes S1-E07").
2. **One entry = one event.** Use exactly one type per entry:
   `QUESTION`, `RESEARCH`, `DECISION`, `HYPOTHESIS`, `EXPERIMENT`, `RESULT`, `ERROR`, `FIX`,
   `DEAD-END`, `LIMITATION`, `OPEN`.
3. **Every claim names its evidence:** a source URL, a file in `bench-results/`, a test name, or a
   commit hash. Without evidence, the entry must be marked `UNVERIFIED`.
4. **Errors are recorded with cause and detection.** For each `ERROR`, state what went wrong, how
   it was detected (which measurement or test exposed it), what the impact was (e.g. a wrong
   number that was briefly reported), and which `FIX` entry resolves it.
5. **Separate measured from believed.** Use the tags **[measured]**, **[modelled]**, **[read]**
   (primary source read), **[mem]** (background knowledge, not re-verified) and **[untested]**.
6. **No product marketing.** Use the numbers with their conditions (hardware, dataset, settings).
7. **Each session starts with a header** (date, branch, starting commit, goal) and **ends with a
   handoff**: state at the end of the session, open items, and what the next session should do first.
8. **Changes to the code belong in git and in a future CHANGELOG.** Only record a change here when
   it was the *consequence of an investigation event*, and link the event.

---

## Session 1 — 2026-12-10 — Phase 0: research, engineering, experimental implementation

- **Branch:** `claude/funny-volta-48udaf`
- **Start:** `b2237ee` (repository holding only README, LICENSE AGPL-3.0, Spanish ROADMAP.md)
- **End:** `bc61fcf` (+ this file)
- **Goal (from the brief):** research, design, implement and experimentally validate NMM, an
  agent-native storage + retrieval engine in Rust. Deliver `init/put/get/search/verify/stats/bench/serve`,
  test six performance hypotheses plus durability, and give a GO/NO-GO verdict.
- **Environment:** cloud VM, Intel Xeon @ 2.30 GHz, 4 vCPU, 15 GiB RAM, virtio disk, Linux 6.18,
  rustc 1.97.0. crates.io, GitHub and Hugging Face were reachable. No `perf`, `zstd` CLI or `sqlite3`
  CLI available.

### Timeline of events

**S1-E01 · QUESTION · 20:0x.** Is the repository greenfield? *Answer:* yes. There was no code, and
the ROADMAP (Phase 0–4, Spanish) was used as the frame. Decision: a Rust workspace with three
crates (`nmm-core`, `nmm-index`, `nmm-cli`) as a modular monolith.

**S1-E02 · RESEARCH.** Primary sources were fetched in parallel: Xet spec (7 pages), FastCDC ATC'16
page, BLAKE3/zstd/Tantivy READMEs, turbopuffer architecture + guarantees, SlateDB design pages,
Quickwit architecture, `object_store` PutMode docs, the SQLite testing page, AgentFS README + SPEC,
and the LongMemEval README. Recorded in `RESEARCH.md`. Points that matter:
- Xet uses keyed BLAKE3, 64 KiB Gearhash CDC, LZ4/BG4, and xorbs **without a footer**. **[read]**
- turbopuffer acknowledges after the object-storage WAL write; SlateDB acknowledges from memory
  by default. **[read]**
- `object_store` LocalFileSystem has `with_fsync` disabled by default. **[read]**
- SQLite crash methodology: slide the injected failure point across every I/O. **[read]**
- **LIMITATION of the research:** these were not fetched: the FastCDC full PDF, the TPDS 2020
  paper, the zstd seekable-format spec, the LongMemEval paper, and AWS/Cloudflare pages on
  conditional PUT. Statements about S3 `If-None-Match` and R2 conditional writes are **[mem]**,
  not verified.

**S1-E03 · DECISION.** Use immutable segments + a manifest sequence published with
*create-if-absent* (the turbopuffer/SlateDB pattern). SQLite as catalog was **rejected**: remote
durability would need log shipping, while the manifest protocol maps 1:1 onto R2/S3.
Acknowledgment happens only after the manifest is durable (SlateDB's default in-memory ack was
rejected).

**S1-E04 · DECISION.** Use **tenant-keyed** BLAKE3 IDs: a random key per store, with derived subkeys
for chunks and object roots. This prevents cross-tenant dedup side channels by construction
(compare Xet's HMAC-protected global dedup).

**S1-E05 · DECISION.** Segments carry a self-describing footer (48 B per chunk) plus a checksummed
trailer, and segment names are content-addressed. This differs from Xet's footerless xorbs: it
lets us verify a segment on its own and needs only two reads to open one.

**S1-E06 · DECISION.** Use established components first: the `fastcdc` crate (v2020), `blake3`,
`zstd`, Tantivy 0.27 for postings, and bundled SQLite only for the FTS5 baseline. No custom
chunker or inverted index.

**S1-E07 · DECISION (novel part).** Two-level content-defined chunking:
- FastCDC for storage (≈64 KiB);
- line-level CDC "fragments" (0.4–2 KiB) for retrieval, deduplicated per namespace.

The index stores **no text**; hit text is read back from the CAS. Hypothesis: lower index
amplification, and an index that deduplicates across versions.

**S1-E08 · EXPERIMENT (tests).** Core tests were written before any benchmarks: streaming
chunker = in-memory chunker (proptest), parsers never panic on arbitrary bytes, sliding fault
injection over every mutating I/O of a commit, ENOSPC, torn manifests, random bit flips,
second-writer fencing. **Result:** 2 test failures on the first run, both test-design issues, not
engine bugs:
- `begin()` refused a writer that bypassed the lock. Fixed by treating the OS lock as advisory and
  the manifest create as the real fence.
- The ENOSPC budget was too small to produce orphans.

Real bug found in the same pass: a staged segment file leaked when `put_file` failed. Fixed.
Commit `08d355e`.

**S1-E09 · RESULT [measured].** The index passed all checks on the first run: edits add ≤3
fragments; as-of visibility; exact mode; budget; recovery after an interrupted update; rebuild
from scratch.

**S1-E10 · RESULT [measured].** Server smoke test: 201 concurrent PUTs → 43 manifest
publications (group commit works), Range → 206, traversal key rejected, SIGTERM drains cleanly.

**S1-E11 · EXPERIMENT [measured] (crash, `bench/crash_test.py`).**
- Scenario A: SIGKILL the server under 6 writers. 0 acknowledged writes lost.
- Scenario B: SIGKILL a multi-file `put`.
- **ERROR S1-E11a (test weakness):** in B, the same directory was re-put every round. After round
  0 everything deduplicated and finished before the kill, so only 2 of 12 kills landed mid-ingest.
  The test was passing without testing much. **FIX:** regenerate content every round, after which
  5 of 12 kills landed mid-ingest, all-or-nothing in every round.

**S1-E12 · DATASETS.** Pinned in `bench/fetch-datasets.sh`:
- LongMemEval-S cleaned `98d7416c`;
- SmolLM2-135M base `93efa2f0` / Instruct `12fd25f7`;
- tantivy history: 129 snapshots between `17d5869a` and `a22c1b18`;
- Cargo.lock crates.

Synthetic data uses seed 42/43.
- **LIMITATION:** the history set came out at 4.1 GB, so `history-2g` = the first 68 snapshots
  (2,128,691,599 B).
- **LIMITATION:** generating the "compressed" dataset with zstd -19 was slow (~10 min). Only
  noted, not fixed.

**S1-E13 · RESULT [measured] (E0 primitives).**
- BLAKE3: 3.4–5.8 GB/s per core.
- FastCDC: ~1.7 GB/s per core.
- zstd-3 per chunk: ~700 MB/s on 4 threads.
- Decode: 5.3 GB/s on 4 threads.
- The entropy probe gains only ~10% on random data, because zstd already bails out quickly on
  incompressible input.

**S1-E14 · RESULT [measured] (E1 history).** Dedup + zstd per chunk ≈ 139x (modelled metadata);
zstd `--long` whole corpus = 87x. Fixed 64 KiB chunking ≈ FastCDC here, because file-level
identity dominates.

**S1-E15 · ERROR (stale binary).** The first end-to-end ingest reported `versions = 32932` =
the file count, although idempotent puts had been implemented.
- *Cause:* `cargo test --release` does not rebuild `target/release/nmm`, and the bench ran a binary
  older than the change.
- *Detected by:* a number that contradicted the design (identical files should not create versions).
- *Impact:* the first H1 figure (13.7 MiB, 147.8x) came from the stale binary. It was superseded
  by S1-E18. **Lesson:** run `cargo build --release` before every benchmark.

**S1-E16 · ERROR (performance).** Ingest ran at 76 MB/s vs 231 MB/s for `cp`+fsync.
- *Cause (inferred, not profiled; no `perf` available):* a fresh 16 MiB chunker window allocated
  per object (33k small files).
- **FIX:** reuse the window across the transaction. Result: **545 MB/s [measured]**.
- **LIMITATION:** the cause was confirmed by the before/after measurement, not by a profiler.

**S1-E17 · ERROR (CLI).** `nmm ls | head` panicked with a broken pipe. **FIX:** restore default
SIGPIPE behaviour on Unix.

**S1-E18 · ERROR (metric) → FIX.** After idempotent puts, `stats.total_ratio` measures *stored
versions*, not client input, so the H1 field showed 5.3x. **FIX:** H1 ratio = input bytes /
physical bytes. Final result: **2.13 GB → 10.5 MiB (193.7x) [measured]**, with 0 byte mismatches.
Supersedes S1-E15's number.

**S1-E19 · ERROR (bug found by ablation).** Model checkpoints reached 1.19x in NMM vs 1.28x with
zstd per file, and fixed-64 KiB chunks reached exactly 1.00x.
- *Cause:* the entropy probe sampled at a byte stride of `len/4096`, which is even. On bf16 tensors
  an even stride sees only mantissa bytes or only exponent bytes, so the probe falsely declared
  chunks incompressible.
- **FIX:** sample 8 contiguous 512 B blocks, plus a unit test with bf16-like data. Result:
  1.276x [measured].
- **Lesson:** ablations against a naive baseline catch bugs that unit tests miss.

**S1-E20 · RESULT [measured] (weakest workload).** Agent trajectories that store the full
history at every step: NMM gets 6.8x at 64 KiB chunks and 25.2x at 4 KiB (on disk), while
whole-corpus zstd `--long` gets 145x. Logged as **OPEN problem B2**. Dictionaries give +43% at
16 KiB, but compression is ~10x slower because a new dictionary compressor is built per chunk
(an implementation limitation).

**S1-E21 · ERROR (search latency).** With text delivery, p95 = 36 ms vs 1.0 ms for refs only.
- *Cause:* after the budget was full, the loop kept looking for smaller fragments and re-ran
  Tantivy with limits up to 65,536.
- **FIX:** stop after 2k misses or when < 256 B remain. Result: p95 1.5 ms.
- A compile error in the first fix attempt meant one run used the old binary. The result was
  discarded and the run repeated.

**S1-E22 · ERROR (unfair baseline → corrected claim).** The selective-transfer saving was first
computed against **uncompressed** object size (97%). The fair baseline is the compressed
full-object download: **88.6%**, below the 90% target at 64 KiB chunks. The 16 KiB ablation gave
95.1% at a −6% storage ratio. Both are reported.

**S1-E23 · HYPOTHESIS → RESULT [measured].** The scale test (1.3M Zipf fragments) first showed
p95 21.6 ms, which **failed** H4. Hypothesis: the dense namespace `Must` clause defeats block-max
WAND pruning. A controlled ablation (`NMM_FORCE_NS_CLAUSE`) gave clause ON p95 18.8 ms vs OFF
**8.9 ms**, with identical results.
- **FIX:** drop the clause when only one namespace is indexed (the side table still enforces
  isolation).
- **LIMITATION:** multi-namespace indexes still pay the clause (OPEN B3).
- Observed run-to-run noise was ~10% (21.6 vs 18.8 ms for the same configuration).

**S1-E24 · RESULT [measured] (FTS5 baseline).** At 1.3M fragments FTS5 was very slow (p50 287 ms)
and its 2.6 GB database dominated the wall time of the benchmark. NMM's index was 412 MB.
Known-item success was equal (≈0.12–0.13; synthetic queries are not a quality measure).

**S1-E25 · RESULT [measured] (LongMemEval-S, 470 questions).**
- Fragment→session recall equals whole-session BM25 (±1 pt).
- Evidence coverage at a 1k-token budget: 0.59 vs 0.41.
- Dedup across haystacks was only 1.02x: the cleaned S set shares few sessions. This was unexpected
  and noted.
- **LIMITATION:** no LLM-judged QA accuracy; tokens estimated as bytes/4.

**S1-E26 · RESULT [measured].** Concurrent readers (separate Store instances) refreshing during
40 commits never saw a torn view. The crash test was rerun on the final binary (seed 3):
1,593 acknowledgments, 0 lost.

**S1-E27 · ERROR (documentation).** The first draft of BENCHMARKS.md stated "≈108k file
versions" from an estimate. The computed value is **118,103**; corrected before commit.

**S1-E28 · DECISION (verdict).** **GO, conditional** for Phase 1, with exit criteria listed in
BENCHMARKS.md §7. Explicit NO-GO claims: 500 MB/s ingest in general, 2 GiB → 120 MiB for arbitrary
data, ≥90% transfer savings on small objects, anything about R2/S3.

### Dead ends and rejected alternatives (this session)

| alternative | why rejected / abandoned | evidence |
|---|---|---|
| SQLite as metadata catalog | needs log shipping for remote durability; doesn't map to object-storage CAS | design (S1-E03) |
| Custom chunker / custom inverted index | established crates were fast enough; no profile justified custom code | E0 (`micro.json`) |
| Storing fragment text in Tantivy | duplicates content; FTS5 (which does this) is 6x larger | `search-*.json` |
| Trained dictionaries as default | no gain at 64 KiB; ~10x slower as implemented | `chunking-*.json` |
| BG4 as default for all data | +4% only on tensors, half the compression speed | `chunking-models.json` |
| zstd-19 for ingest | 12 MB/s | `micro.json` |
| Entropy probe as a CPU-saving device | only ~10% saved on random data; kept mainly to avoid pointless work | `micro.json` |

### Limitations of this session's evidence

- Shared 4-vCPU VM with unknown disk QoS; ~10% noise; cycles/byte estimated from wall time at the
  nominal 2.3 GHz.
- "Cold cache" means `posix_fadvise(DONTNEED)`; the hypervisor's own cache cannot be dropped.
- No profiler was available. Performance causes were inferred and confirmed by before/after runs only.
- The 1M-fragment scale corpus is **synthetic** (Zipf); it was used for latency only.
- `search-scale.json` (the FTS5 comparison) predates the namespace-clause fix; its NMM columns
  equal the "clause ON" row.
- Untested: R2/S3 (not implemented), power loss, macOS/Windows, NVMe VM, >4 cores, Xet run as a
  direct baseline, semantic search, LLM-judged QA.
- Research gaps: conditional-PUT semantics of S3/R2 are **[mem]**; several primary papers were not
  read in full (S1-E02).

### Open items carried forward

| id | open item | Phase 1 exit criterion |
|---|---|---|
| B1 | small-object ingest is single-core (no cross-object pipeline) | ≥500 MB/s on small-file corpora |
| B2 | sub-chunk cross-file redundancy (trajectories 25x vs 145x) | ≥50x with random access, or drop the claim |
| B3 | multi-namespace index latency (~20 ms p95) | per-namespace index partitions |
| B4 | open cost / manifest growth (R1, R2) | catalog checkpoint, incremental manifests |
| B5 | deep verify serial per segment | parallel verify |
| R3 | R2/S3 backend unbuilt, conditional PUT unverified | verify on the real service *first* |
| R4 | power-loss untested | FS-level fault simulator |
| R5 | no GC/compaction | retention-aware GC that respects writer leases |
| — | no auth/TLS on the server | token/mTLS via proxy, then native |

### Handoff to the next session

- **State:** all 24 tests pass, the crash test passes, and benchmarks are reproducible from
  BENCHMARKS.md §6. Raw data is in `bench-results/` (29 files). Datasets are not committed
  (`bench-data/` is gitignored); rebuild them with `bench/fetch-datasets.sh` and `nmm bench gen`.
- **First actions:**
  1. Read S1-E02's research gaps.
  2. Verify R2/S3 conditional-PUT behaviour against the real service before writing the backend.
  3. Implement the cross-object ingest pipeline (B1) and re-run `ingest-source` / `ingest-scale`.
  4. Rerun `search-scale --fts5` on the current binary to refresh the stale table row.
- **Always** run `cargo build --release` before benchmarking (S1-E15).

---

## Session 2 — 2026-12-10 — Phase 1.1: Core Validation & Competitive Research

- **Branch:** `phase-1.1` (branched from `main` at `61e7abe`; merged to `main` at session end per user request)
- **Start:** `61e7abe` (Phase 1 squash-merged into `main`)
- **End:** `2550b5a` (+ docs/tracker update & merge to `main`)
- **Goal:** Independently reproduce Phase 1 baselines, conduct primary-source web research across 10 core systems topics, close major Phase 1 gaps (multi-namespace retrieval, retention-aware compaction + pins, S3/R2 spec audit, simulated power-loss testing), run competitive real-data storage & retrieval benchmarks, and issue explicit GO/PARTIAL/NO-GO verdicts per workstream.
- **Environment:** cloud VM, Intel Xeon @ 2.30 GHz (AVX2), 2 vCPU, 7.8 GiB RAM, 85 GiB free disk, Linux 6.18.65 (`x86_64`), `rustc 1.100.0`. Installed `restic 0.16.4`, `borg 1.2.8`, `zstd 1.5.5`, `pyarrow`, `zstandard`. No real Cloudflare R2 / AWS S3 credentials or macOS/Windows hosts available.

### Timeline of events

**S2-E01 · RESEARCH [read].** Closed S1-E02's research gaps by reading primary sources across all 10 required topics and recording findings in `RESEARCH.md` (commit `9497ecf`):
- Lucene Block-Max WAND (ECIR 2020 PMC7148045), SQLite FTS5 (`sqlite.org/fts5.html`), RocksDB Tuning Guide, SlateDB GC + RFC 0004 Checkpoints + RFC 0026 summary, Restic v2 format spec, BorgBackup 1.4 internals, Git packfile format (`gitformat-pack`), Zstd Seekable Format spec, VCDIFF RFC 3284, CrashMonkey/ACE (`arXiv:1810.02904`), Cloudflare R2 Conditional Operations, AWS S3 Conditional Writes, LongMemEval (`arXiv:2410.10813`).
- Key architectural takeaway from S3/R2 official specs: AWS S3 returns `412 Precondition Failed` on `If-None-Match: *` and `409 ConditionalRequestConflict` on concurrent conditional races, while Cloudflare R2 uses `409 ObjectLockedByBucketPolicy` for transient lock contention and requires writer-id metadata (`x-amz-meta-write-id`) to disambiguate lost-response retries. **[read]**

**S2-E02 · EXPERIMENT [measured] (immutable baseline reproduction).** Built Phase 1 (`61e7abe`) into `/tmp/nmm-p1-baseline` (`sha256: 30c45cde...`), verified all 40 baseline tests passed, and ran `N=5` independent repetitions (`bench/reproduce_baseline_p11.py`, `bench-results/p1.1/baseline-p1.json`) on 2 vCPUs before any code changes.
- Reproduced Phase 1 compression ratios identically: **24.86×** on SWE-agent grouped 4 MiB zstd-9 (matching Phase 1's `24.9×`), **141.20×** on 65 Tantivy snapshots (`input/physical`; `5.21×` store-internal), **6.15×** on SWE-agent default, **11.90×** on held-out SWE-smith (`SWE-bench/SWE-smith-trajectories`).
- Throughput on 2 vCPUs is `59–96 MB/s` (vs Phase 1's `558–884 MB/s` on 8 cores), bounded by zstd-3 parallel ceiling (`287.8 MB/s` on 2 vCPUs, `bench-results/p1.1/portability-and-micro.json`).

**S2-E03 · EXPERIMENT → RESULT [measured] (Workstream B: trajectory compression).** Tested 9 lossless strategies (`bench/traj_research_p11.py`, `bench-results/p1.1/traj-research.json`) on both primary SWE-agent (`871.7 MB`, 13,340 files) and independent held-out SWE-smith (`369.8 MB`, 3,013 files):
- `grouped_4m_zstd9`: **26.41×** (SWE-agent) / **12.15×** (SWE-smith).
- `grouped_16m_zstd9_ldm`: **26.44×** / **12.71×**.
- Non-random-access ceiling `whole_stream_zstd9_ldm`: **30.60×** / **13.07×**.
- **DEAD-END:** `delta_depth1_sibling_zstd9` (`17.01×` / `8.99×`) and `event_dedup_grouped_4m_zstd9` (`24.08×` / `11.39×`) both *underperformed* plain grouped frames.
- **DECISION:** `50×` lossless is empirically unreachable on completed single-file rollouts; grouped 4–16 MiB zstd-9 already captures **86%–97%** of the whole-stream ceiling. Rejected delta chains and event-level dedup to avoid unjustified codec complexity.
- **Follow-up (`bench/traj_incremental_p11.py`, `bench-results/p1.1/traj-incremental.json`):** Replaying 80 real SWE-agent trajectories as 16 incremental prefix checkpoints (`1,253` snapshots, `40.4 MB`) yielded **36.06×** (`1.43 ms` random-read p95, 0 mismatches) for NMM grouped 4 MiB zstd-9 vs **5.32×** for per-snapshot zstd-3.

**S2-E04 · DECISION → FIX (Workstream D: retention-aware compaction & pins).** Implemented `Store::compact(&CompactOptions)`, CLI `nmm compact`, snapshot/reader pins (`pin_snapshot`/`unpin`/`active_pins` under `pin/<id>.json`), and compaction-aware `Store::refresh()` (commit `9fdaa1e`).
- **Key invariant solved:** Rewriting retained records into a higher-seq compacted segment would break `Selector::AsOfSeq(old_snap_seq)` if `seq` were overwritten. Solved via backward-compatible `orig_seq: Option<u64>` (`TAG_PUT_SEQ = 4`, `TAG_DEL_SEQ = 5` in `record.rs`). Fully-live `Raw`/`Zstd`/`ZstdGroup` frames copy verbatim without re-compression; only partially-live groups repack.

**S2-E05 · DECISION → FIX (Workstream E: S3/R2 audit & simulated power loss).**
- Audited `crates/nmm-core/src/s3.rs` against official R2/S3 specs and fixed 4 concrete gaps (commit `9fdaa1e`): added `x-amz-meta-write-id`, separated R2 `409 ObjectLockedByBucketPolicy` (retryable) from AWS `409 ConditionalRequestConflict`, fixed lost-response ownership reconciliation, and streamed multipart uploads from disk in `part_size` buffers (`multipart_file`) with `404 NoSuchUpload` reconciliation.
- Implemented CrashMonkey/ACE-inspired `PowerLossBackend` (`backend.rs`, `tests/power_loss.rs`) replaying crash images at every barrier (unsynced drops, torn writes, reordered manifest detection).
- **ERROR S2-E05a (test bug):** `power_loss.rs` initially recorded `ops_after_c3` *after* `checkpoint()`, causing a false assertion on crash images between commit 3 and checkpoint. **FIX:** Captured `ops_after_c3` immediately after commit 3.
- **ERROR S2-E05b (test bug):** `compaction_and_gc_over_s3_preserves_snapshots` used seeds `1, 2, 3` with `txt(seed)` doing `seed | 1`, making `v2 == v3` (idempotent no-op, so `versions_pruned == 0`). **FIX:** Used distinct odd seeds `1, 3, 5`; test passes.

**S2-E06 · DECISION → RESULT [measured] (Workstream C: per-namespace index partitioning).** Resolved S1-E23's OPEN B3 by implementing format-v2 per-namespace partitioning (`index/meta.json` + `index/ns/<ns>/{tantivy,frags.log}`), bounded LRU partition cache (`NMM_INDEX_CACHE_NS`, default 64), and lazy loading (commit `8a875cc`).
- Built a real 4-namespace store (`source`, `swesmith`, `trajs`, `trajs_extra`: 53,942 files, 2.88 GB, **1,833,589 real fragment occurrences / 1,129,792 unique fragments**, zero synthetic duplication; 60.2 s build).
- Head-to-head vs Phase 1 monolithic index on the exact same store (`bench-results/p1.1/search-p11-*.json` vs `search-p1-*.json`):
  - `source`: `4.15 ms` → **2.24 ms** warm text p95 (**1.85× faster**; refs p95 `3.12 → 1.10 ms`, **2.85×**).
  - `swesmith`: `6.33 ms` → **3.45 ms** (**1.84× faster**).
  - `trajs`: `11.99 ms` → **5.08 ms** (**2.36× faster**).
  - `trajs_extra`: `17.79 ms` → **6.09 ms** (**2.92× faster**; refs p95 `16.99 → 5.38 ms`, **3.16×**).
- Vs baselines: **46.7×–54.1× faster** than default SQLite FTS5 (`104.65–186.74 ms` p95), **95.1×–145.8× faster** than external-content SQLite FTS5 (`212.95–503.13 ms` p95). Standalone Tantivy (stored text, latest-only, no CAS/dedup) is `~1.6 ms` faster (`0.64 ms` on `source`, `1.84 ms` on `swesmith`), cleanly separating Tantivy's BMW gain from NMM's CAS fetch + zstd + BLAKE3 verify cost.
- Concurrency sweep (`c=1, 8, 32, 64, 128` on 2 vCPUs): scales to `713–1,348 QPS` with tightly bounded RSS (`137→158 MiB` on `source`, `191→211 MiB` on `trajs_extra`).

**S2-E07 · RESULT [measured] (Workstream A: competitive storage).** Ran `bench/competitive_storage_p11.py` (`bench-results/p1.1/competitive-storage.json`) across `history`, `trajectories`, and `source`:
- `trajectories` (`871.7 MB`): NMM grouped 4M zstd-9 **24.86× @ 63.1 MB/s** > `tar+zstd3 --long=27` (`24.68×`, no random access) >> Borg zstd-9 (`6.98× @ 22.6 MB/s`) > Borg zstd-3 (`6.41×`) > Restic (`6.39×`).
- `history` (`2.06 GB`, 65 snapshots): Git packed **345.3×** (wins on pure source version history via `OFS_DELTA`) > NMM grouped **166.5× @ 95.8 MB/s** > NMM default **141.2× @ 96.3 MB/s** > Borg zstd-3 (`123.2× @ 32.4 MB/s`) > Restic (`106.8× @ 27.0 MB/s`) > `tar+zstd3 --long=27` (`65.3×`).
- `source` (`448.6 MB`): `tar+zstd3 --long=27` (`9.64×`, no random access) > NMM grouped **8.76×** > NMM default (`6.46×`) > Borg (`6.35×`) > Restic (`6.19×`).

**S2-E08 · RESULT [measured] (LongMemEval + citation check + SIGKILL crash).**
- LongMemEval (`bench-results/p1.1/longmemeval-p11.json`, all 500 questions, 470 non-abstention): added standalone fragment-level BM25 baseline and automated byte-exact citation check. Result: **2,914/2,914 (100.00%) byte-exact citations** (0 mismatches); matches standalone fragment BM25 within ~0.3–1.5 pts (beats it at 1,024 tokens: `57.1%` vs `55.6%`) and beats whole-session BM25 by `+16.0` to `+21.4` pts at 1K–2K tokens.
- 15-round SIGKILL crash test (`bench-results/p1.1/crash-p11.json`): **445/445 acknowledged HTTP writes durable (0 lost)**, **15/15 interrupted bulk PUTs atomic**, **0 verify errors**.

**S2-E09 · RESULT [measured] (Workstream F: binary & portability audit).**
- `bench-results/p1.1/portability-and-micro.json`: **11.13 MB** stripped binary (`86.98 MB` with debuginfo), dynamic deps limited to `libc`, `libm`, `libgcc_s`, 20 direct external crates (247 transitive), `3.89 ms` p50 startup, `5.23 MiB` idle `nmm serve` RSS.
- **LIMITATION:** Only `x86_64-unknown-linux-gnu` was built and executed; macOS (`x86_64`/`aarch64`) and Windows (`x86_64-msvc`) remain **[untested]**.

**S2-E10 · DECISION (verdicts).** Issued explicit per-workstream verdicts in `PHASE1.1.md`: **GO** for Workstreams A, B, D; **PARTIAL** for Workstreams C (1.83M tested; 5M–10M real fragments unverified on 7.8 GiB RAM), E (real R2/S3 credentials unavailable — **UNVERIFIED**), and F (Linux x86_64 only).

### Dead ends and rejected alternatives (Session 2)

| alternative | why rejected / abandoned | evidence |
|---|---|---|
| Sibling depth-1 delta encoding for trajectories | `17.01×` (SWE-agent) / `8.99×` (SWE-smith) — strictly worse than grouped 4 MiB zstd-9 (`26.41×` / `12.15×`) | `bench-results/p1.1/traj-research.json` |
| JSONL event-level dedup + grouped frames | `24.08×` / `11.39×` — underperforms plain grouped frames; zstd's 4–16 MiB window already subsumes line repetition | `bench-results/p1.1/traj-research.json` |
| `whole_stream_zstd19_ldm` in research script | Stalled on 871 MB at 2 vCPUs (~3 MB/s); replaced with level 3 + level 9 LDM ceilings | `bench/traj_research_p11.py` |
| `50×` lossless compression claim on completed single-file rollouts | Empirically unreachable even without random access (`30.60×` / `13.07×` ceiling) | `bench-results/p1.1/traj-research.json` |

### Open items carried forward from Session 2

| id | open item | exit criterion |
|---|---|---|
| R3 | Real Cloudflare R2 / AWS S3 integration (`tests/s3_real.rs`) | Run against dedicated R2 & S3 test buckets with authorized credentials |
| C-10M | `5M–10M` real-fragment retrieval scale | Run on ≥32 GiB RAM host with real multi-GB corpus (zero synthetic duplication); target ≤20 ms warm p95 |
| F-OS | Native macOS (Intel/Apple Silicon) & Windows builds | Build and run `cargo test --release` on macOS and Windows CI runners |
| R1/R2 | Manifest growth & full in-RAM catalog at `>10⁷` chunks | Incremental manifests and/or lazy segment/catalog loading |
| SEC-1 | Payload encryption at rest & server auth/TLS | AEAD chunk encryption (for parity with Restic/Borg on untrusted object storage) + native auth/TLS |

### Handoff to the next session

- **State:** Branch `phase-1.1` merged cleanly into `main`. All **45 workspace tests** pass (`cargo test --release`), SIGKILL crash test passes (`445/445` durable, `15/15` atomic), and all raw Phase 1.1 artifacts are in `bench-results/p1.1/` (17 JSON files) with `BENCHMARKS.md` and `REGRESSIONS.md` auto-generated via `python3 bench/report_p11.py`.
- **First actions for next session:**
  1. Provision a dedicated Cloudflare R2 test bucket and run `tests/s3_real.rs` to close R3 (`UNVERIFIED` → `VERIFIED`).
  2. Run `5M–10M` real-fragment retrieval evaluation on a ≥32 GiB RAM host to close C-10M.
  3. Set up cross-platform CI (macOS Intel/ARM64 + Windows x86_64) to close F-OS.

