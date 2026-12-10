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
