# R-23 fresh-store diagnostic (Phase 1 closure; no gate; not a B2 rerun)

Command: `bench/closure/r23_fresh.sh /home/user/bins/nmm-cand /home/user/work/r23store bench-results/phase1-closure/r23/fresh 2 4`
(candidate `1f0da366…0428`; the B2 churn workload, bench/p14/churn.py, cache 2, 8 namespaces x 150 queries, no `--reference`).

| build | run | p95 ms | server storage reads |
|---|---|---|---|
| 1 | warm r1 (first run after the build) | **12.42** | **824 MB** |
| 1 | warm r2-r4 | 6.49-6.89 | 9.4 MB, 0, 0 |
| 1 | cold r1-r4 (page cache dropped) | 9.45-10.21 | 1,060 MB each |
| 2 | warm r1 (first run after the build) | 6.94 | 0 |
| 2 | warm r2-r4 | 7.00-8.06 | 0 |
| 2 | cold r1-r4 | 9.28-11.45 | 1,068 MB each |

All 16 runs return identical hit lists (`55ade10a…`).

Findings (measured):
- A first run whose index files are not in the page cache shows the tail: p95 about 1.8x
  the warm runs that follow it, the same order as Phase 1.6 B2 candidate rep 1 (13.3 ms vs
  8.7-10.0 ms).
- A fresh build alone does not cause it. After build 2 the page cache still held the store, and run 1
  was normal. The variable is storage reads, not the build.
- Each B2 rep starts a new server on the same store copy. A warm-up run that is not counted, or a
  cold condition with the cache dropped before every rep, removes the asymmetry. Both are written into the external B2
  protocol (EXTERNAL_VALIDATION_HANDOFF.md §5).

Hypothesis, not established: Phase 1.6 B2 candidate rep 1 was such a run. Its server I/O was not
recorded (`server_io` was added to churn.py in the closure), so this cannot be confirmed from the
historical data. The B2 FAIL stands unchanged.
