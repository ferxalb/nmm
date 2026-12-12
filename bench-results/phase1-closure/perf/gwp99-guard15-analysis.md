# A4 guard result and attribution attempt (Phase 1 closure)

Verdict on all 15 ABBA reps (G-WP99 workload, candidate vs `87ecf72`): p99 ratio of medians
**1.0601 [0.9231, 1.1127]**. The upper bound is above 1.10, so the guard **FAILS**. Stage 1 alone (5 reps):
0.933 [0.763, 1.113]. Per amendment A4, local engineering closure is INCOMPLETE.

Medians over 15 reps (candidate / `87ecf72`):

| Metric | Ratio |
|---|---|
| p50 | 1.026 |
| p99 | 1.060 |
| max | 0.952 |
| commits/s | 0.975 |
| write_bytes | 0.992 |
| wchar | 1.003 |
| disk bytes | 1.002 |

In paired reps the candidate's p99 was lower in 4 of 15.

Attribution attempt (code reading, no new measurement):
- Server I/O is unchanged (write_bytes, wchar, disk bytes), so the closure added no I/O.
- The serve path calls the same `tx.put_bytes`, `tx.delete` and `tx.commit` per request as on
  `07b6cc9`. Differences: a few small `Vec`s per batch in `commit_group`, two atomics per write
  (D3), one `check_poisoned` branch per put, and one `fault::hit` per new chunk, which without a
  configured fault is a `Once` check plus one atomic load.
- None of these accounts for about 50 µs at p50. **Root cause not identified.** Hypotheses,
  untested: code layout and alignment changes in the release binary, and host drift (the
  baseline's own p99 fell from 3.4–4.4 ms in stage 1 to 3.0–3.6 ms in stage 2).

Not done: profiling (`perf`), or an A/A run of `87ecf72` against itself to measure layout or host
variance. Either is the next step. The contract gate G-WP99 (vs Phase 1.4 `nmm-base16`) passes:
0.898 [0.794, 0.994]. The concurrent group-commit benchmark shows no cost (PUT/s 1.053 [1.015, 1.114]).
