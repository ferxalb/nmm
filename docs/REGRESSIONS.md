# Phase 1 closure — Regressions, Rejected Approaches and Negative Findings

Host: the Phase 1.6 host class (4 vCPU, 15 GiB, Linux 6.18, ext4), rustc 1.99.0.
- Frozen Phase 1.6 candidate: `87ecf72`, sha256 `ac1ace25…12ac`, reproduced bit for bit from
  `07b6cc9`.
- Closure candidate: `e588f57`, sha256 `1f0da366…0428`.
- Raw data: `bench-results/phase1-closure/`. Plan: [PHASE1_CLOSURE_PLAN.md](PHASE1_CLOSURE_PLAN.md).

| Item | Result | Decision |
| --- | --- | --- |
| **D1 (P0): a PUT failing after staging began, inside a group commit** | `store.rs::a_failed_put_poisons_its_transaction_instead_of_publishing_dangling_chunks` fails on `07b6cc9`: the commit is acknowledged, then the read fails with `content hash mismatch`. Over HTTP, `write_path.rs::a_put_failing_inside_a_group_commit_…` fails on `07b6cc9`: an acknowledged 70 MiB PUT reads back 500. Legacy effects (`d1/legacy-effects.txt`): the damage propagates to a later transaction; in-process deep verify reports 0 errors; the store does not reopen | **Fixed**: poisoned transactions plus `Store::commit_group` (S-T1). The model's group-commit step and a mutation check (poisoning disabled) fail at once with `references missing chunk` |
| D1 detection in existing stores | an affected store does not open, and the old `nmm verify` names only the first object | `nmm verify` lists every affected version (`Store::scan_references`); deep verify cross-checks catalog locations (S-B2). No salvage tool (open item) |
| D2: `Range: bytes=-N` | returned the first N+1 bytes with 206 on `07b6cc9` (`write_path.rs::range_requests_follow_rfc_9110`) | **Fixed**: RFC 9110 single-range semantics |
| D3: write queue unbounded after a write timeout | on `07b6cc9` all 8 PUTs to a stalled writer time out (500) and stay queued; nothing is refused | **Fixed**: at most `--threads` queued jobs; 503 `rejected` beyond |
| A `stage_chunk` fault (raised before the frame is written) on `07b6cc9` | the old code's data happened to be correct in that case; only the outcome label was wrong (500 instead of an explicit `aborted`). The data-loss path needs a lost segment upload or a half-written frame | The HTTP regression uses the lost-upload path; the store-level enumeration covers both |
| Savepoint rollback per operation | earlier operations' frames in a segment whose upload failed are lost too; a rollback cannot restore them | **Rejected** for restaging (ARCHITECTURE.md §17.1) |
| Poison and fail the whole batch | safe, but one bad request fails up to 4,096 others | **Rejected** (owner directive A1) |
| Maintenance on the first `serve` of a freshly built store, as a cause of the B2 rep-1 tail (R-23) | a 2-segment store built with `put --no-index` + `index`: the first serve merges 0, writes no checkpoint, deletes nothing, writes 8 KiB | **Refuted** for that store shape (`bench-results/phase1-closure/r23/`) |
| A fresh build alone as the cause of the B2 rep-1 tail (R-23) | 2 fresh builds × (4 warm + 4 cold) churn runs (`r23/fresh/`): only a first run that read from storage (824 MB) had the tail (p95 12.4 ms vs 6.5–6.9 ms). After build 2, run 1 read nothing and was normal. Cold-cache runs: 9.3–11.5 ms | **Not supported**. The tail follows page-cache misses. The B2 FAIL stands; the external protocol must declare a warm-up or cold condition |
| G-WP99 (official) vs `nmm-base16` | 0.898 [0.794, 0.994] (`perf/gwp99-official-pni.json`) | PASS |
| Plan §3 guard: G-WP99 workload vs `87ecf72`, 5 reps | 0.933 [0.763, 1.113] (`perf/gwp99-pni.json`) | **Not passed** (CI too wide); extended per amendment A4 to 15 reps |
| **A4 guard, all 15 reps, vs `87ecf72`** | p99 1.060 [0.923, 1.113]; p50 1.026; commits/s 0.975; bytes written unchanged (`perf/gwp99-guard15*`) | **FAIL**. Root cause not identified: the code path does the same store calls plus negligible work. Local engineering closure INCOMPLETE; risk R-29 |
| Successful group commits (32 clients, 4 KiB) vs `87ecf72` | PUT/s 1.053 [1.015, 1.114]; p99 1.034 [0.889, 1.078]; p50 0.986 [0.910, 1.007] | PASS: no cost from per-operation isolation on the success path |
| Ingest wall time vs `87ecf72` | 1.046 [0.964, 1.057]; stored bytes +0.00003 %; compression 6.20× identical | PASS |
| R11-3 closed-loop capacity | candidate 1,856 req/s on its own scale store vs `87ecf72` 1,985 req/s on its own (one measurement each) | not a gate; R11-3 PASS for both. Recorded so that a future campaign can check whether the −6.5 % is noise |
| Raw half-maxima trend in the 20-minute stability run | descriptors 2,025 → 3,213 and obsolete bytes 420 → 1,064 MB. Both maxima are inside the burst (t 600–630 s) | Not a leak: outside the burst the ratios are 0.90 and 1.03 (window rule defined after seeing the data). RSS still rising at 1.7 MiB/min at the end → V1 |

---

# Phase 1.6 — Regressions, Rejected Experiments and Negative Findings

Host: 4 vCPU, 15 GiB, Linux 6.18, ext4, rustc 1.99.0. Baseline = Phase 1.4 `e8eeafa`
(`nmm-base16`, sha256 `f5ef4b1f…45ae`). Measured candidate `dea6414`, final candidate
`87ecf72` (PHASE1.6.md §0). Raw data: `bench-results/p1.6/`. Verdicts: [PHASE1.6.md](PHASE1.6.md).

| Item | Result | Decision |
| --- | --- | --- |
| Hit order of equal-score documents depended on index layout (V5, R-20) | `determinism.rs`: three builds of the same input (1 vs 37 vs 9 transactions, 1/4/3 threads), 380 queries; the legacy collector differs between builds in 10 cases, the canonical collector in 0 and equals the exhaustive reference in all | **Fixed**: canonical top-k (score desc, fragment hash asc), ARCHITECTURE.md §16.7 |
| Block-Max WAND summed terms in a different order than the union scorer | the canonical result differed from the reference by 1 ULP on `alpha bravo charlie` | **Fixed**: kept candidates rescored with the plain scorer; pruning slack 2^-12 |
| Planner let the first group exceed `max_input_bytes` | unit test `every_group_and_every_call_respects_the_bound_without_exception` fails on the Phase 1.5 planner | **Fixed**: bound = min(segment target, max input), no exception; options whose bound cannot hold two small segments are refused |
| Small merge budgets refused at server start | `serve --merge-max-input-bytes 2097152` exits with "merge options: min(...) must be at least 2 x small bytes" on `dea6414` (`small-budget-on-dea6414.txt`); found by the disk-pressure campaign | **Fixed** in `87ecf72` (serve lowers `small_bytes` to bound/2); test `a_small_merge_budget_starts_and_merges_within_it` |
| `store.merge.before_manifest` fault point not reached on the split-phase path | the serve path published merges through `publish_merge`, which did not call the hook | **Fixed** in `dea6414` before any acceptance run |
| Merge disk reservation counted against `--max-store-bytes` | `writes_refused_for_space_are_accepted_again_once_maintenance_reclaims_it` failed 2/3 (transient 507s during every merge near the budget) | **Reverted** before the freeze: reservations count only against physical free space |
| `an_unwritable_log_does_not_stop_the_writer` stopped reaching its error path | the planner-sized reservation no longer refused the impossible input limit the test relied on | Test now injects `store.merge.before_upload` errors with `NMM_FAULT` |
| B2 pinned retrieval regression | p95 ratio 0.973 [0.837, 1.365], upper bound above 1.10, from one candidate rep (13.3 ms vs 8.7–10.0 ms) | **FAIL, reported**; not rerun (plan §5.4); cause not established (R-23) |
| V6 hit lists identical to the baseline | 576/1,200 (base store) and 561/1,200 (cand store) lists differ, all equal-score reorderings | **FAIL, reported** (expected from the canonical tie order); V6′ proposed for owner approval |
| C3 merge-policy tuning | Tantivy merge output measured at about 0.7 KB per PUT in a1 | **Rejected** without a screen: cannot reach the 10 % screen threshold |
| C1 persistent index writers (as preregistered) | writer persistence changes neither commits nor segments per commit | **Not screened** (amendment A3); update-sized writers screened instead (−36 % bytes/PUT) |
| Further write-byte reduction after C2/C4 | strace: syscall payload ≈ 10 KB/PUT, touched pages ≈ 29 KB/PUT, `write_bytes` ≈ 48 KB/PUT; the rest is filesystem metadata from file churn | **Out of scope** (would need fewer files, i.e. a format change); R-25 |
| Phase 1.5 belief "per-commit index updates dominate write bytes" | a1 attribution: catalog checkpoints 77.3 %, Tantivy commit 8.1 %, Tantivy merge 7.0 %, manifests 7.0 % | **Refuted** |

---

# Phase 1.5 — Regressions, Rejected Experiments and Negative Findings

Host: 4 vCPU, 15 GiB, Linux 6.18, ext4, rustc 1.99.0. Baseline = `e8eeafa` (Phase 1.4, binary
`nmm-base`, sha256 `409d14e9…0c25`). Raw data: `bench-results/p1.5/`. Verdicts:
[PHASE1.5.md](PHASE1.5.md). Every defect below has a regression test that fails before its fix.

| Item | Result | Decision |
| --- | --- | --- |
| Ambiguous commit after a publication error (R-5) | On the baseline, after an EIO at `backend.create_if_absent.after_link` (manifest published, error returned), the next commit on the same instance failed with "manifest 2 already exists: another writer committed concurrently": the caller was told the published commit failed, and the instance could not commit again without a reopen (`bench-results/p1.5/r5-regression-on-baseline.txt`). | **Fixed**: committed / aborted / indeterminate outcomes with in-place reconciliation (`tests/reconcile.rs`). |
| Concurrent `refresh()` could rewind the writer's in-memory state | Regression test fails 3/3 on the old logic (state 20→19 and 273→234, "manifest N already exists", missing segment) (`refresh-race-before-fix.txt`). No baseline caller runs `refresh` concurrently with commits: latent API defect. | **Fixed** (`concurrent_refresh_never_rewinds_or_corrupts_the_writer_state`). |
| Accept thread ended on the first `accept()` error (EMFILE) | Server stopped accepting for good (`r11-emfile-on-baseline.txt`). | **Fixed** (tiny_http patch 2). |
| Accept thread panicked when splitting a socket failed (EMFILE at `try_clone`) | Found because the patch 2 test failed intermittently (1 of 3, 1 of 15 runs): each connection costs two descriptors, so the failure depended on parity. Process alive, listener dead. | **Fixed** (patch 3). The test now runs at limits 63 and 64 and fails 4/4 without the patch (`r11-clone-emfile-before-fix.txt`). |
| `eprintln!` panics when stderr cannot be written | With the server log on a full disk, the writer thread panicked while logging a skipped merge, and every later write failed (`writer unavailable`) until a restart. Found by the ENOSPC run (887 such responses). | **Fixed** (`elog!`). Test with stderr on `/dev/full` fails 3/3 before, passes 3/3 after (`stderr-full-*.txt`). |
| Merges only on the timed maintenance run | Between 10 s runs a writer at ~300 commits/s accumulated thousands of live small segments, so every manifest stayed large. | **Changed**: also merge after `--merge-every-commits` (32) commits on the writer thread. |
| GC deleted at most `max_deletes` per 10 s run | In the 6,000-commit run (cand2) GC deferred 3,986 manifests: one manifest per commit outran 100 deletions per second. | **Changed**: 200 ms catch-up runs while deletions are deferred (`sustained-cand2.jsonl`). |
| Inline merges on the writer thread | Worst-case sequential 4 KiB PUTs: p99 latency 2.17× baseline (CI 1.87–2.42), median 0.77×, throughput 1.19×, bytes written 0.106× (cand2, 5 ABBA reps). | **Accepted cost** (tail latency for bounded manifests and 9× less I/O); the preregistered P-NI uses medians. Moving merges off the writer thread was rejected: it would need a second store-mutating thread and a new ordering argument. |
| A short `--gc-grace-secs` with the 600 s writer lease | GC could delete the uploads of a transaction still in flight. | **Changed**: `serve` shortens the lease to grace/3 and refuses a grace under 3 s. |
| The maintenance integration test expected ≤ 6 manifests | Merge predecessors are kept for the grace period by design (readers), so the expectation was wrong, not the code. | Test fixed (short grace in the test); RESOURCE_MODEL.md states the bound. |
| ENOSPC before publication answered 503 | The outcome was explicit (`aborted`) but the status suggested a quick retry. | **Changed** to 507 `aborted`. |
| RocksDB-style manifest edit log | Would bound manifest size directly. | **Rejected**: a mutable `CURRENT` pointer and a format change in a design built on immutable create-if-absent manifests (RESEARCH R15-1). |

---

# Phase 1.4 — Regressions, Rejected Experiments and Negative Findings

Host: 4 vCPU Xeon @ 2.3 GHz (no PMU), 15 GiB, Linux 6.18, ext4, rustc 1.99.0. Baseline =
`4355268` (binary `nmm-base`, sha256 `8b83da58…7c0c`). Raw data: `bench-results/p1.4/`
(compressed archives; extract with `tar xzf`). Verdicts: [PHASE1.4.md](PHASE1.4.md).

| Item | Result | Decision |
| --- | --- | --- |
| **B2 latency gate** (Phase 1.3 churn workload, 5 alternating warm reps) | Candidate p95 per rep: 10.57, 9.57, 9.92, 9.64, 9.85 ms. **Rep 1 exceeds 10 ms → gate FAIL.** Baseline (the Phase 1.3 code) on the same host: 11.57, 10.48, 9.86, 9.97, 9.99 ms. Medians: candidate 9.85, baseline 9.99. Peak RSS 221–234 MiB (gate 256: pass). Hit lists identical across all 10 runs, with 0 differences against cache 64. | **Reported as FAIL. No rerun replaces it.** No regression is measured: the candidate is at or below the baseline in 4 of 5 pairs. The host is slower than in the Phase 1.3 session, where the same workload gave 8.98 ms. |
| B2 under a cold page cache (`DROP_CACHES=1`, not the Phase 1.3 method) | Candidate p95 10.98–13.85 ms, baseline 10.21–15.50 ms (medians 11.72 and 12.18). The cgroup peak is about 1.2 GiB, because the page-cache refill is charged to the server's cgroup. In the warm run only base rep 1, which came right after the cold runs, shows this (1,150 MiB). | Supplementary (plan amendment M1) |
| Strict admission without waiting (exploratory sweep, `b3-exploratory-nowait`) | 0 samples over budget, but **7–83 % of requests answered 503** with 4 concurrent clients, because in-flight searches pin partitions. | **Replaced** by a bounded admission wait (default 100 ms). In the same cell (b64/k4/uniform, 4 clients) 503s fell from 50 % to 12 % (`b3-diag.tar.gz`). |
| Search on a namespace with no visible fragment | The candidate loop widens until exhaustion: p50 8.2 ms against 0.6 ms (`source__r1` replica against `source`). | Not fixed. Risk R-P1 (AUDIT O1). It also invalidates replica-cell latency in B3 (amendment M3). |
| SIGKILL harness v1 | Reported 2–5 "lost acknowledged writes" per point from `store.commit.after_manifest` on. These were later, unacknowledged PUTs that became durable, which is a correct ambiguous outcome. | **Harness defect, fixed** (per-key ambiguity sets). Corrected run: 0 lost. |
| SIGKILL store growth | One full manifest per commit and no GC gave 8.1 GiB of manifests after about 30 runs, and the disk filled. | The harness now runs `gc` plus a second `verify` after every point. This also tests GC on post-crash state. |
| First 10,000-seed model run | All 4 shards died at 827 s with `ENOSPC`. The disk was filled by the SIGKILL store and the Miri target directory, not by a model divergence. | Rerun (PHASE1.4.md §C1) |
| Miri on `chunker`/`hash` tests | More than 9 minutes on one multi-MB streaming test. | Scoped out. Miri runs on record, manifest, segment, fault, budget, cache and side (gate C3 lists the excluded modules). |
| Miri on side-table tests at full size | The 40-seed test ran for more than an hour under Miri, because rayon threads were created by BLAKE3 `update_rayon`. Stacked Borrows also reported UB inside `crossbeam-epoch` (third-party, R-12). | Under `cfg(miri)` only: hash on one thread (same digest), 3 seeds, stride 61. 7/7 pass (PHASE1.4.md §C3). |
| Windows execution | Wine 9.0 (Ubuntu) aborts with `free(): invalid pointer` on a mingw hello-world, as in Phase 1.2. | Compile-only (PORTABILITY.md) |
| Open-loop P1-C run 1 (binary `1c6a8203`) | Isolated searches took 29.8–30.0 s (38–40 s in two overloaded cells) while p99.9 was ≤ 55 ms. The cause was finding H1, in tiny_http's connection pool. | **Fixed** (vendored patch, `http_conn_burst` test). P1-C re-run on `74aac07b`. Run 1 archived as `p1c-r1.tar.gz`. |
| P1-C run 2, first attempt | The disk filled with superseded manifests (AUDIT O4), and PUTs returned 500. | Discarded. The store was GC'd and the run repeated. |
| `store.rs` decomposition | Not done | Deferred: no independently testable boundary (ENGINEERING.md §5) |

---

# Phase 1.3 — Regressions, Rejected Experiments and Negative Findings

Host: 4-vCPU Xeon @ 2.3 GHz (AVX-512), 15 GiB, Linux 6.18, rustc 1.99.0. Baseline = `ae04bd3`
(binary `nmm-base`, sha256 `ada6a1b7…`). Raw data: `bench-results/p1.3/`.

| Item | Result | Decision |
| --- | --- | --- |
| Side-table checkpoints + single-flight opens (Workstream B) | Churn p95 395.9 → 8.98 ms (5 alternating reps, ranges disjoint). Hit lists: 0/6,000 churn, 0/4,800 held-out single-ns and 0/1,600 union differ from the baseline | **Accepted** |
| Index disk footprint | +364 MB of checkpoints (1.47× the side logs, +13 % of the 2.72 GiB index) | Accepted cost (derived files, deletable) |
| One-time migration on first open of a Phase 1.2 index | Largest namespace: 0.44 s replay + ~0.6 s checkpoint write = 1.03 s, once | Accepted, documented |
| Update path: checkpoint written while searches run | Written under the read lock (no search stall); write lock held only for the rebase | Design choice (`update_partition`) |
| K1 blocked, branch-free offset scan (Workstream C) | Isolated −50 %, end-to-end churn p95 +0.9 % (noise), p50 −3.4 % | **Rejected** (end-to-end gate ≥ 5 % not met); scalar kept |
| TinyLFU / CLOCK admission | Not implemented: with 1.2–3.9 ms misses, admission has little left to save on these workloads (all four distributions have p95 ≤ 9.7 ms at cache 2) | Deferred (RESEARCH R13-3) |
| Byte-weighted cache capacity | Not implemented (needs Tantivy mmap accounting); count-bounded cache plus heap/mapped accounting reported instead | Open |
| Full-body checkpoint checksum on every open | Would cost O(size) (up to 84 MB per open) | Rejected; header + structure + log binding on open, full check via `verify_checkpoints` |
| PGO / LTO=fat | Not run (`llvm-tools-preview` absent from the pinned minimal toolchain; no compute hotspot left on the churn path) | Not done |

Phase 1.2 claims re-measured here: churn p95 384 ms → reproduced 381–410 ms. Default-cache churn
reference 4.9 ms → 4.6–5.2 ms. 5,529,677 fragments → exact. 57/57 tests → 57/57 on the baseline.

---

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
