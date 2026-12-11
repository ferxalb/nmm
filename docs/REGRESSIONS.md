# Phase 1.2 — Regressions, Rejected Experiments and Negative Findings

Phase 1.2 numbers are on a 4-vCPU Xeon (not the 2-vCPU host of Phase 1.1); baseline = `0632def`
plus the A6 arena fix (without it the baseline cannot index on this host). Formal latency
comparisons are in `BENCHMARKS.md` §Phase 1.2.

| Item | Result | Decision |
| --- | --- | --- |
| Baseline test suite on 4 vCPU | 2 index tests fail (Tantivy arena < 15 MB/thread) | Defect A6, fixed |
| Smaller initial Tantivy top-k (k + slack instead of `max(4k,16)`) | First version: trajs text p95 regressed (budget skips forced re-search). Filtered version: 4/4000 tuning hit lists differ at equal-score top-k boundaries | **Rejected**, reverted; Phase 1.1 rule kept |
| Trained zstd dictionaries per 64 KiB chunk (H-B1) | Held-out: 0.45× (trajs_extra) and 0.90× (swesmith) of grouped 4 MiB frames' ratio | **Rejected** |
| Prefix-decoded fetch, cached visibility resolve, serial single-run reads | Hit lists identical to baseline (4000/4000 tuning) | Accepted (see BENCHMARKS for held-out reps) |
| Cross-namespace search | New capability; single-namespace hit lists unchanged (4000/4000) | Accepted |
| H-C1 parallel partition search (cross-namespace) | 8 ns / 5.5M fragments: HTTP text p95 24.6 → 10.7 ms; hit lists identical | Accepted |
| H-A1 prefetch next ingest window | source 0.935×, trajs 1.00×, +60–100 MiB RSS | **Rejected** |
| H-B2 cross-directory group packing | swesmith ratio 7.23× → 10.30× but random-read p95 +180 % | **Rejected** (Pareto point recorded) |
| Compaction re-encode level (B-C1) | compacted 16.76 → 14.27 MiB (fresh 13.93) | Fixed |
| Phase 1.1 claims not reproduced | swesmith 11.90× (layout unrecorded → 7.23×), 45/45 tests (fails on > 2 cores), 5.23 MiB idle RSS (7.1–7.2 MiB here) | Documented in AUDIT.md / PHASE1.2.md |

---

# NMM — Phase 0 / Phase 1 / Phase 1.1 Regression Matrix (`REGRESSIONS.md`)

> **Auto-generated** from `bench-results/p1.1/*.json` by `python3 bench/report_p11.py`.
> Note: Phase 1 published numbers were measured on an 8-core host; Phase 1 baseline and Phase 1.1 below were measured head-to-head on the exact same 2-vCPU Xeon host (`N=5` independent repetitions).

## 1. Core Storage & Ingestion Regression Matrix

| Workload | Metric | Phase 1 Baseline (2 vCPU) | Phase 1.1 (2 vCPU) | Delta | Status |
| --- | --- | ---: | ---: | ---: | --- |
| `traj_default` | Median Ingest (MB/s) | 72.6 | 70.2 | -3.2% | PASS (within noise) |
| `traj_default` | Input/Physical Ratio | 6.15× | 6.15× | +0.00× | PASS (exact) |
| `traj_default` | Peak RSS Median (MiB) | 155.7 | 156.4 | +0.7 MiB | PASS |
| `traj_default` | Verify Errors / Mismatches | 0 / 0 | 0 / 0 | 0 | PASS |
| `traj_g4m_l9` | Median Ingest (MB/s) | 63.6 | 59.7 | -6.1% | PASS (within noise) |
| `traj_g4m_l9` | Input/Physical Ratio | 24.86× | 24.86× | +0.00× | PASS (exact) |
| `traj_g4m_l9` | Peak RSS Median (MiB) | 181.7 | 178.0 | -3.7 MiB | PASS |
| `traj_g4m_l9` | Verify Errors / Mismatches | 0 / 0 | 0 / 0 | 0 | PASS |
| `history` | Median Ingest (MB/s) | 93.6 | 92.0 | -1.8% | PASS (within noise) |
| `history` | Input/Physical Ratio | 141.20× | 141.20× | +0.00× | PASS (exact) |
| `history` | Peak RSS Median (MiB) | 61.3 | 60.9 | -0.4 MiB | PASS |
| `history` | Verify Errors / Mismatches | 0 / 0 | 0 / 0 | 0 | PASS |
| `swesmith_g4m_l9` | Median Ingest (MB/s) | 59.7 | 60.5 | +1.3% | PASS (within noise) |
| `swesmith_g4m_l9` | Input/Physical Ratio | 11.90× | 11.90× | +0.00× | PASS (exact) |
| `swesmith_g4m_l9` | Peak RSS Median (MiB) | 141.5 | 144.3 | +2.8 MiB | PASS |
| `swesmith_g4m_l9` | Verify Errors / Mismatches | 0 / 0 | 0 / 0 | 0 | PASS |

## 2. Multi-Namespace Retrieval Regression & Improvement Matrix (1.83M Real Occurrences)

| Namespace | Metric | Phase 1 Monolithic | Phase 1.1 Partitioned | Improvement | Status |
| --- | --- | ---: | ---: | ---: | --- |
| `source` | Warm Text p95 (ms) | 4.15 | **2.24** | **1.85× faster** | IMPROVED |
| `source` | Warm Refs p95 (ms) | 3.12 | **1.10** | **2.85× faster** | IMPROVED |
| `swesmith` | Warm Text p95 (ms) | 6.33 | **3.45** | **1.84× faster** | IMPROVED |
| `swesmith` | Warm Refs p95 (ms) | 5.51 | **2.70** | **2.04× faster** | IMPROVED |
| `trajs` | Warm Text p95 (ms) | 11.99 | **5.08** | **2.36× faster** | IMPROVED |
| `trajs` | Warm Refs p95 (ms) | 11.35 | **4.05** | **2.80× faster** | IMPROVED |
| `extra` | Warm Text p95 (ms) | 17.79 | **6.09** | **2.92× faster** | IMPROVED |
| `extra` | Warm Refs p95 (ms) | 16.99 | **5.38** | **3.16× faster** | IMPROVED |

## 3. Correctness, Durability & Integrity Suite

| Check | Phase 1 (`61e7abe`) | Phase 1.1 (`4844e59`) | Status |
| --- | --- | --- | --- |
| Workspace `cargo test --release` | 40 passed, 0 failed | **45 passed, 0 failed** (incl. compaction, pins, power_loss, per-ns LRU) | IMPROVED |
| SIGKILL HTTP Durability (15 rounds) | 0 lost | **445/445 acked writes durable, 0 lost, 0 verify errors** | PASS |
| SIGKILL Bulk PUT Atomicity (15 rounds) | 100% atomic | **15/15 atomic, 0 verify errors** | PASS |
| Simulated Power-Loss (`PowerLossBackend`) | Not tested | **100% pass across every barrier, torn writes, reordered manifest** | NEW |
| LongMemEval Citation Byte-Exactness | Not automated | **2,914 / 2,914 (100.00%)** | NEW |
| Real Cloudflare R2 Integration | Skipped (no creds) | **UNVERIFIED** (no dedicated bucket/creds in VM) | UNVERIFIED |
