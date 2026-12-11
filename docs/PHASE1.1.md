# NMM — Phase 1.1 Experimental Report (`PHASE1.1.md`)

**Branch:** `phase-1.1` (branched from `main` at `61e7abe`; not auto-merged)  
**Evaluated Commit:** `4844e597d714a33af4834e538e023bf173917d7f`  
**Binary SHA-256 (`target/release/nmm`):** `3a894f493b10956cf8eb5e8de5288bed12213b46ec7c13ece5dd3248ee7ffe68`  
**Immutable Phase 1 Baseline Binary SHA-256 (`61e7abe`):** `30c45cde89d7459bb31bebd010b52db5b9ad272255aa7f389f3785ae8933028c`  
**Host:** 2 vCPU `Intel(R) Xeon(R) CPU @ 2.30GHz` (AVX2), 7.8 GiB RAM, Linux `6.18.65` (`x86_64`), `rustc 1.100.0`

---

## 1. Executive Verdicts by Workstream

| Workstream | Verdict | Summary of Evidence |
|---|---|---|
| **A. Competitive Storage Evaluation** | **GO** | Validated head-to-head against Git packed history, Restic `0.16.4`, BorgBackup `1.2.8`, raw filesystem, and `tar + zstd-3 --long=27` across 3 real datasets (`history` 2.06 GB, `trajectories` 871.7 MB, `source` 448.6 MB). NMM grouped 4 MiB zstd-9 wins decisively on AI trajectories (**24.86× @ 63.1 MB/s** vs Restic `6.39×`, Borg `6.41–6.98×`, and `tar+zstd` `24.68×` without random access) and beats Restic/Borg on all 3 corpora. Git packed history wins on pure source-code version history (**345.3×** vs NMM **166.5×**). |
| **B. Trajectory Compression Research** | **GO** | Evaluated 9 lossless strategies across primary SWE-agent (`871.7 MB`, 13,340 files) and independent held-out SWE-smith (`369.8 MB`, 3,013 files), plus incremental step-by-step checkpoints (`40.4 MB`, 1,253 snapshots). Proved grouped 4–16 MiB zstd-9 captures **86%–97%** of the non-random-access whole-stream zstd-9+LDM ceiling (`26.44× / 30.60×` on SWE-agent; `12.71× / 13.07×` on SWE-smith). `50×` lossless on completed single-file rollouts is empirically unreachable without lossy transforms; avoided adding delta/event-dedup complexity that underperformed grouped frames. Preserved the exact `24.86×` operating point and reached `36.06×` on incremental prefix checkpoints. |
| **C. Extreme Retrieval Performance** | **PARTIAL** | Implemented format-v2 per-namespace index partitioning (`index/ns/<ns>/`), bounded LRU partition cache (`NMM_INDEX_CACHE_NS`, default 64), and lazy loading. Achieved **1.84×–2.92× faster warm p95** vs Phase 1 monolithic index on a **1.83M-occurrence (1.13M unique) real multi-namespace store**: `2.24–6.09 ms` warm text p95 across all 4 namespaces (meets ≤5 ms single-NS and ≤10 ms multi-NS targets). **46.7×–145.8× faster** than default and external-content SQLite FTS5; ~1.6 ms overhead vs standalone Tantivy cleanly attributed to CAS fetch + zstd + BLAKE3 verification. LongMemEval (500 real questions): **2,914/2,914 (100.00%) byte-exact citations**, matches standalone fragment BM25 and beats whole-session BM25 by +16–21 pts at 1K–2K token budgets. **PARTIAL** because 5M–10M real fragments could not be evaluated on this 7.8 GiB / 2-vCPU VM without synthetic duplication. |
| **D. Catalog, Compaction & Integrity** | **GO** | Implemented retention-aware `Store::compact()` + CLI `nmm compact`, backward-compatible `orig_seq` (`TAG_PUT_SEQ`/`TAG_DEL_SEQ`) preserving exact `Selector::AsOfSeq` semantics across compaction, reader/snapshot pins (`pin_snapshot`/`unpin`/`active_pins`) honored by both GC and compaction, verbatim frame copy for live frames, and compaction-aware `Store::refresh()`. Verified by unit, store, S3-emulated, and concurrent reader/pin/corruption tests (all passing). |
| **E. Remote Durability & Failure Testing** | **PARTIAL** | Audited `s3.rs` against official Cloudflare R2 and AWS S3 conditional-write specs and fixed 4 real gaps (`x-amz-meta-write-id`, R2 `409 ObjectLockedByBucketPolicy` vs AWS `409 ConditionalRequestConflict`, lost-response reconciliation, streaming multipart uploads + `NoSuchUpload` reconciliation). Implemented CrashMonkey/ACE-inspired `PowerLossBackend` testing every fsync barrier, torn writes, and reordered manifests (`power_loss.rs`: 100% pass). Re-verified 15-round SIGKILL tests (**445/445 acked HTTP writes durable, 15/15 bulk PUTs atomic, 0 verify errors**). **PARTIAL** because real Cloudflare R2 / AWS S3 bucket credentials are unavailable in this VM — real-service validation remains **UNVERIFIED** (never substituted with emulator results). |
| **F. Performance Ceiling & Portability** | **PARTIAL** | Profiled primitive ceilings on 2 vCPUs: BLAKE3 `4,866 MB/s`, FastCDC `1,640 MB/s` (1T), zstd-3 parallel `287.8 MB/s` (proving zstd CPU is the bottleneck on unique text at 2 vCPUs; >1 GB/s requires higher core count or lower compression). Stripped binary is **11.13 MB** (linking only `libc`, `libm`, `libgcc_s`), 20 direct external crates, `3.89 ms` p50 startup, `5.23 MiB` idle `nmm serve` RSS. **PARTIAL** because only `x86_64-unknown-linux-gnu` was built and executed; macOS (Intel/Apple Silicon) and Windows builds were not executed in this Linux-only environment. |

---

## 2. Detailed Findings & Architectural Decisions

### 2.1 Immutable Phase 1 Baseline Reproduction
Before modifying any code, Phase 1 (`61e7abe`) was compiled to an immutable binary (`/tmp/nmm-p1-baseline`) and benchmarked across `N=5` independent repetitions on this 2-vCPU Xeon host (`bench-results/p1.1/baseline-p1.json`), then compared head-to-head against Phase 1.1 (`bench-results/p1.1/eval-p11.json`):
- **Compression ratios reproduced identically:** `24.86×` on SWE-agent grouped 4 MiB zstd-9 (matching Phase 1's reported `24.9×`), `141.20×` on 65 Tantivy snapshots (`input/physical`, `5.21×` store-internal excluding idempotent identical re-puts), `6.15×` on SWE-agent default, and `11.90×` on held-out SWE-smith.
- **Throughput scaling explained:** Phase 1's published `558–884 MB/s` numbers were measured on an 8-core machine. On this 2-vCPU host, both Phase 1 baseline and Phase 1.1 run at `59–99 MB/s` with `60–185 MiB` peak RSS and zero regressions (`REGRESSIONS.md`).

### 2.2 Workstream A — Where NMM Wins, Loses, and Differs
Full auto-generated tables are in [`BENCHMARKS.md`](BENCHMARKS.md#5-workstream-a--competitive-storage-evaluation).
- **Where NMM genuinely wins:** Multi-agent trajectories (`24.86× @ 63.1 MB/s` vs Restic `6.39× @ 57.0 MB/s` and Borg zstd-9 `6.98× @ 22.6 MB/s`) and source trees (`8.76×` vs Restic `6.19×`, Borg `6.35×`). NMM's directory-keyed grouped frames exploit cross-file similarity that per-chunk compressors (Restic, Borg) miss completely, while preserving `0.8–1.4 ms` random object reads (which `tar + zstd --long=27` cannot provide).
- **Where NMM genuinely loses:** Pure source-code version history (`history`, 65 commits of Tantivy): Git's offline `git gc` delta packfiles reach **345.3×** (`5.98 MB`) vs NMM grouped **166.5×** (`12.39 MB`), because Git encodes small line edits as byte-level `OFS_DELTA` patches rather than storing modified 16–64 KiB CDC chunks.
- **Explicit capability differences:** Restic and BorgBackup provide client-side AEAD encryption by default; NMM currently provides keyed BLAKE3 integrity/tenant separation without payload encryption-at-rest (a deliberate scope boundary for Phase 1.1).

### 2.3 Workstream B — Trajectory Compression Pareto Frontier
Full tables in [`BENCHMARKS.md`](BENCHMARKS.md#6-workstream-b--trajectory-compression-pareto-frontier) and `bench-results/p1.1/traj-research.json`.
- **Single-file rollouts:** Grouped 4 MiB zstd-9 achieves `26.41×` (raw frame ratio; `24.86×` inside NMM segments with footers/manifests) on SWE-agent and `12.15×` on held-out SWE-smith — **86%–97%** of the non-random-access whole-stream zstd-9+LDM ceiling (`30.60×` / `13.07×`).
- **Negative results kept honest:** Sibling depth-1 delta encoding (`17.01×` / `8.99×`) and JSONL event-level dedup + grouped frames (`24.08×` / `11.39×`) both *underperformed* plain grouped frames because zstd's 4–16 MiB sliding window already subsumes both exact event repetition and cross-file sibling similarity with lower metadata overhead. Per our engineering rules, we did **not** add unjustified codec complexity.
- **Incremental step checkpoints:** On 80 real SWE-agent trajectories replayed as 16 step-by-step prefix checkpoints (`1,253` snapshots, `40.4 MB`), NMM grouped 4 MiB zstd-9 achieved **36.06×** (`1.43 ms` random read p95, 0 mismatches) vs **5.32×** for per-snapshot zstd-3.

### 2.4 Workstream C — Per-Namespace Partitioning & Retrieval
Full tables in [`BENCHMARKS.md`](BENCHMARKS.md#7-workstream-c--extreme-multi-namespace-retrieval-183m-real-fragment-occurrences).
- **Why partitioning won:** Phase 1's monolithic Tantivy index wrapped every query in `BooleanQuery(Must(text), Must(TermQuery(ns)))`, which prevented Block-Max WAND from pruning high-IDF postings belonging to other namespaces. Partitioning into `index/ns/<ns>/{tantivy,frags.log}` removes the `ns` filter completely, restores pure Block-Max WAND, and cuts warm text p95 by **1.84×–2.92×** (and refs-only p95 by **2.04×–3.16×**) across 1.83M real occurrences.
- **Bounded memory:** `NMM_INDEX_CACHE_NS` (default 64) caps open Tantivy partitions with LRU eviction; concurrency sweep from `c=1` to `c=128` threads kept peak RSS tightly bounded (`137→158 MiB` on `source`, `191→211 MiB` on `trajs_extra`) while scaling throughput to `713–1,348 QPS` on 2 vCPUs.
- **Attribution vs baselines:** NMM beats default SQLite FTS5 by **46.7×–54.1×** and external-content FTS5 by **95.1×–145.8×** on warm p95. Standalone Tantivy (with text stored directly inside Tantivy's doc store, latest-only, no CAS/dedup) is `~1.6 ms` faster at p95 (`0.64 ms` vs `2.24 ms` on `source`), cleanly separating Tantivy's BMW speed from NMM's CAS byte-range fetch + zstd decompress + BLAKE3 verify cost.
- **LongMemEval:** Across all 500 real questions (470 non-abstention), NMM delivered **2,914/2,914 (100.00%) byte-exact citations**, matched the stronger standalone fragment-level BM25 baseline on context-budget evidence coverage (beating it at 1,024 tokens: `57.1%` vs `55.6%`), and outperformed whole-session BM25 by `+16.0` to `+21.4` percentage points at 1K–2K token budgets.

### 2.5 Workstream D — Compaction, Pins & Catalog Integrity
- Added backward-compatible `orig_seq: Option<u64>` (`TAG_PUT_SEQ = 4`, `TAG_DEL_SEQ = 5`) in `record.rs` so compacted segments preserve exact `Selector::AsOfSeq(snap_seq)` visibility even after rewriting into a higher-seq segment.
- Implemented `Store::pin_snapshot`, `Store::unpin`, and `Store::active_pins` (stored under `pin/<id>.json` with optional TTL), enforced by both `Store::gc()` and `Store::compact()`.
- Implemented retention-aware `Store::compact(&CompactOptions)` (supports `keep_versions`, `keep_since_ms`, `prune_deleted`, `min_sparsity`, `dry_run`), copying fully-live `Raw`/`Zstd`/`ZstdGroup` frames verbatim without re-compression and repacking only partially-live groups.
- Upgraded `Store::refresh()` to detect non-append manifest transitions (compaction) and atomically reload state via checkpoint or segment footers.

### 2.6 Workstream E — S3/R2 Spec Audit & Deterministic Power-Loss Testing
- **S3/R2 audit fixes in `crates/nmm-core/src/s3.rs`:**
  1. Added `x-amz-meta-write-id` header on conditional `PUT`s so ambiguous lost-response retries verify writer identity (not merely payload equality).
  2. Separated Cloudflare R2 `409 ObjectLockedByBucketPolicy` (transient/retryable conflict) from AWS S3 `409 ConditionalRequestConflict` (precondition failure).
  3. Fixed lost-response reconciliation so `create_if_absent` verifies ownership via readback/HEAD.
  4. Streamed multipart uploads from disk in `part_size` chunks (`multipart_file`) instead of buffering entire segments in RAM, and added `404 NoSuchUpload` reconciliation on ambiguous `CompleteMultipartUpload`.
- **Durability taxonomy (explicitly distinguished):**
  - *Process termination (`SIGKILL`):* Verified (`crash-p11.json`: 15/15 HTTP rounds, 445/445 acked writes durable; 15/15 bulk PUTs atomic; 0 verify errors).
  - *Simulated storage power loss (`PowerLossBackend`):* Verified (`power_loss.rs`: exhaustive replay at every barrier, torn writes, and reordered manifest detection — 100% pass).
  - *Physical power loss (real NVMe/SSD FTL with volatile write cache):* **UNVERIFIED** (requires physical hardware power-cut rig).
  - *Real remote S3/R2 durability:* **UNVERIFIED** (no dedicated bucket/credentials available in this VM).

---

## 3. Full Test Suite Results

Executed via `cargo test --release` on commit `4844e597`:
- `nmm-core` unit tests: **14 passed, 0 failed**
- `nmm-core` `power_loss`: **2 passed, 0 failed**
- `nmm-core` `s3_emulated`: **6 passed, 0 failed**
- `nmm-core` `s3_real`: **2 passed (skipped — `NMM_S3_ENDPOINT` unset; real R2 UNVERIFIED)**
- `nmm-core` `store`: **16 passed, 0 failed**
- `nmm-index` unit tests: **3 passed, 0 failed**
- `nmm-index` `index`: **2 passed, 0 failed**
- **Total:** **45 passed, 0 failed**

---

## 4. Unresolved Risks & Next Priorities

1. **Real Cloudflare R2 / AWS S3 Validation (`UNVERIFIED`):** Must run `tests/s3_real.rs` against a dedicated R2 bucket and AWS S3 bucket with explicitly authorized test credentials before claiming remote production readiness.
2. **10M Real-Fragment Scale (`PARTIAL`):** Validated up to `1.83M` real fragment occurrences (`1.13M` unique) on 7.8 GiB RAM. Evaluating `5M–10M` real fragments requires a higher-RAM host (≥32 GiB) and a larger real corpus download.
3. **Cross-Platform Native Builds (`PARTIAL`):** Linux `x86_64` is fully validated; macOS (`x86_64`, `aarch64`) and Windows (`x86_64-msvc`) require CI runners on those targets.
4. **Payload Encryption at Rest:** Currently out of scope; required before parity with Restic/Borg on untrusted object storage.

---

## 5. Reproducibility Commands

```bash
# Build & run full test suite
cargo test --release && cargo build --release

# 5-rep baseline vs Phase 1.1 ingestion
python3 bench/reproduce_baseline_p11.py --bin /tmp/nmm-p1-baseline --label phase1-baseline --reps 5 --out bench-results/p1.1/baseline-p1.json
python3 bench/reproduce_baseline_p11.py --bin ./target/release/nmm --label phase1.1 --reps 5 --out bench-results/p1.1/eval-p11.json

# Workstream A: competitive storage
python3 bench/competitive_storage_p11.py --nmm ./target/release/nmm --out bench-results/p1.1/competitive-storage.json

# Workstream B: trajectory compression & incremental checkpoints
python3 bench/traj_research_p11.py --out bench-results/p1.1/traj-research.json
python3 bench/traj_incremental_p11.py --nmm ./target/release/nmm --data bench-data/trajectories --out bench-results/p1.1/traj-incremental.json

# Workstream C: LongMemEval (500 questions + fragment BM25 + citation check)
./target/release/nmm bench longmemeval bench-data/longmemeval_s_cleaned.json --store /tmp/lme-p11 > bench-results/p1.1/longmemeval-p11.json

# Workstream E: 15-round SIGKILL crash test
python3 bench/crash_test.py --rounds 15 --seed 11 --bin ./target/release/nmm > bench-results/p1.1/crash-p11.json

# Regenerate the Phase 1.1 sections in docs/BENCHMARKS.md and docs/REGRESSIONS.md
python3 bench/report_p11.py
```
