# NMM — Phase 1.4: Core Consolidation & Deterministic Stability

Branch: `claude/gifted-einstein-hze4ul`. Started from `4355268` = `origin/main` (Phase 1.3 merged
as PR #4). **Not merged.** Plan with frozen gates and amendments M1–M5:
[PHASE1.4_PLAN.md](PHASE1.4_PLAN.md). Machine-readable verdicts:
`bench-results/p1.4/acceptance.json`.

Companion documents: [INVARIANTS.md](INVARIANTS.md), [CONCURRENCY.md](CONCURRENCY.md),
[RESOURCE_MODEL.md](RESOURCE_MODEL.md), [FAILURE_MODEL.md](FAILURE_MODEL.md),
[AUDIT.md](AUDIT.md) §Phase 1.4, [RESEARCH.md](RESEARCH.md) §Phase 1.4 (evidence ledger),
[REGRESSIONS.md](REGRESSIONS.md) §Phase 1.4, [BENCHMARKS.md](BENCHMARKS.md) §Phase 1.4,
[PORTABILITY.md](PORTABILITY.md), [ARCHITECTURE.md](ARCHITECTURE.md) §14,
[ENGINEERING.md](ENGINEERING.md) §5. Raw artifacts: `bench-results/p1.4/` (compressed).

Host: 4 vCPU Xeon @ 2.3 GHz (no PMU), 15 GiB, Linux 6.18, ext4 on `/dev/vda`, cgroup v1
memory controller, rustc 1.99.0 (pinned) plus nightly for Miri, cargo-fuzz and the sanitizers.

| binary | sha256 | source | used for |
|---|---|---|---|
| `nmm-base` | `8b83da58…7c0c` | `4355268` (Phase 1.3) | baseline in B2 and the regression check |
| `nmm-cand` | `d90bba09…173b` | `703aee5` | B2 (gate run) |
| `nmm-cand-sigkill` | `a39641d7…218a` | `5c7adaf` plus test-only changes (no runtime difference) | C6 main campaign |
| `nmm-cand2` | `cd3598eb…efb0` | `f7fb801` before rustfmt of `cache.rs` (code-identical) | B3 sweep, diagnostics |
| `nmm-f7fb801` | `1c6a8203…aecc` | `f7fb801` | B4, P1-C run 1 |
| `nmm-h1` | `74aac07b…49aa` | `da25661` (H1 fix; no other runtime change since `f7fb801`) | P1-C run 2, C6 checkpoint supplement, H1 burst test |

## 1. Outcome

**Verdict: PARTIAL.** Every P0-A and P0-C gate that ran passed, and P0-B's budget gates passed,
but **B2 fails its absolute latency threshold in 1 of 5 reps** (10.57 ms > 10 ms). The rule in
the plan makes that a non-GO. A confirmatory run on the final binary, after the gate, shows the
same picture for both the Phase 1.3 code and the final code: 2 of 5 reps above 10 ms each, with
medians 9.94 and 9.90 ms. The threshold sits inside this host's run-to-run spread, and there is
no regression. No ranking change, no lost write and no memory-safety defect is open.

Defects fixed with regression tests: **F1** (a second index instance ran writer recovery),
**F2** (leaked temporary checkpoints) and **H1** (stranded keep-alive connections in
tiny_http's pool, found by the P1-C load runs). New operational limits are recorded instead
of fixed: disk growth from per-commit manifests without GC in `serve` (R-9), and load shedding
that never triggers below `--queue-depth` connections (R-11).

| Gate | Status | Evidence (summary) |
|---|---|---|
| A1 `unsafe` inventory | PASS | U1–U5 in CONCURRENCY.md §6, each with its preconditions and enforcement. One claim qualified (U1: external mutation is not covered). |
| A2 invariants tested or qualified | PASS | I-IX2 (amended), I-IX3a, I-IX5, I-IX6, I-B1, I-B2 with tests. External mutation is marked *not protected*. |
| A3 checkpoint fault coverage | PASS | ENOSPC and EIO at create, before fsync, before rename and after rename (`lifecycle.rs`), plus SIGKILL at the same 4 points (§C6). Log and results are intact in every case. |
| A4 bounded recovery | PASS | One full replay per corrupt generation, then replaced. At most 3 candidates. Replay memory ≤ 4 MiB + 64 KiB. |
| A5 no open corruption or memory-safety defect | PASS | F1 and F2 fixed, each with a regression test that fails on `4355268`. No sanitizer finding in NMM code. |
| B1 budgets enforced | PASS | `budget.rs` and `cache.rs` tests, Loom models, `lifecycle.rs` admission test. |
| **B2 churn p95 ≤ 10 ms, RSS ≤ 256 MiB, 0 hit diffs** | **FAIL** | p95 by rep: 10.57 / 9.57 / 9.92 / 9.64 / 9.85 ms. RSS 221–234 MiB (pass). 0 hit diffs (pass). The baseline on this host measures 9.86–11.57 ms. §B2. |
| B3 budget sweep | PASS | 60 cells (4 budgets × 3 working sets × 5 patterns). **0 of 1,226 samples over budget.** Cells without replicas: 0 rejections. §B3. |
| B4 sustained churn RSS | PASS | 1,500 s, 340,692 queries: RSS max +6.1 MiB from the 10–20 % window to the last 10 % (limit +16 MiB), 0 budget samples over the limit. §B4 |
| B5 cgroup peak reported | PASS | Reported next to VmHWM for every B2/B3/B4 run. |
| C1 ≥ 10,000 model seeds | PASS | Store model: seeds 0–9,999 pass, with fault injection at 7 commit boundaries. Index model: seeds 0–323 pass, checked against a fresh rebuild. §C1 |
| C2 Loom | PASS | 5 models at preemption bound 3 on the production cache code. 3 mutations each caught. Rerun after the admission-wait change: 5/5. |
| C3 Miri | PASS (scoped) | `nmm-core` record, manifest, segment, fault: 5/5. `nmm-index` budget, cache, side checkpoints: 7/7. zstd FFI test unsupported. A third-party Stacked Borrows report in `crossbeam-epoch` (via rayon) is avoided under `cfg(miri)` and recorded as R-12. §C3 |
| C4 fuzz ≥ 30 min per target | PASS | 7 targets × 1,801 s with ASan, about 286M executions, 0 crashes and 0 oracle failures. `range` and `codec` plateau early. §C4 |
| C5 ASan / TSan | PASS | TSan: 59/59 tests in `nmm-core` and `nmm-index`; 8 reports, all in third-party `oneshot` (fence synchronization, classified as false positives). ASan: 7 fuzz targets, 0 errors. §C5 |
| C6 SIGKILL at commit boundaries | PASS | Main campaign: 37/42 kills landed. The 5 late checkpoint hits not reached in 60 s were then covered by the supplement, 12/12 on a fresh store per point. 95,115 acknowledged PUTs, **0 lost**, 0 verify errors before and after GC. §C6. |
| P1-A decomposition | PASS (partial scope) | `cache.rs`, `budget.rs`, `sync.rs` and `fault.rs` extracted. Lock order defined. `store.rs` not split (justified in ENGINEERING.md §5). |
| P1-B device characterization | DONE (characterization) | fio 5 reps plus a commit-path probe. fdatasync about 90 µs, publication 0.2–0.3 ms, cold 4 KiB read about 45 µs. I/O is not the bottleneck. A per-commit flush this fast suggests a host write cache (power-loss durability is unverifiable here). | §P1-B |
| P1-C open-loop overload | DONE (characterization); 1 defect found and fixed (H1) | Below capacity p99 ≤ 32 ms. At 120–200 % goodput holds at 1,228–1,318 req/s, and recovery is immediate. No 503 at any load (queue never full, O5). §P1-C |
| P1-D 10M fragments, competitors, LongMemEval | NOT-RUN | §P1-D |
| P1-E remote and portability | BLOCKED (real R2/S3: no authorized credentials); portability PARTIAL | aarch64 Linux under qemu: 77 pass, 0 fail (2 `s3_real` early returns not counted as runs). Windows: compiled, not executed. macOS: not compiled. §P1-E |

## 2. What changed

- **Checkpoint generations** (I-IX2, I-IX3a, I-IX6). Every publication writes a fresh immutable
  file `frags.{log_len}.{nonce}.ckpt`, and nothing that may be mapped is renamed over or
  rewritten. Load is read-only, newest first, with at most 3 candidates. The legacy `frags.ckpt`
  is still read. The writer garbage-collects superseded, rejected and temporary files, which
  fixes F2.
- **One index writer per directory** (`index/WRITER.lock`, I-IX5). Every other instance is
  read-only, which fixes F1.
- **Byte budgets** (`budget.rs`, `cache.rs`, I-B1).
  - Strict reservations with RAII charges.
  - Opens are admitted by an estimate and corrected to the measured size.
  - Only unpinned partitions are evicted. Pinned ones stay charged.
  - A bounded 100 ms admission wait, then 503.
  - A separate writer budget for update working memory.
- **Streaming replay.** The side-log tail is replayed in 4 MiB pieces.
- **Bounded HTTP admission** (I-B2): intake queue of 256, queueing deadline of 5 s, then 503
  with `Retry-After`.
- **Fault points** (`nmm_core::fault`): 14 named points across store commit, backend
  publication, index update and checkpoint publication. They are controlled by the `NMM_FAULT`
  environment variable or by thread-scoped rules in tests.
- **HTTP connection pool fix (H1).** `tiny_http` 0.12.0 is vendored in `third_party/tiny_http`
  with a one-rule patch to `TaskPool::spawn`, wired through `[patch.crates-io]`
  (`third_party/README.md`). Test: `crates/nmm-cli/tests/http_conn_burst.rs`.
- **No format change.** Phase 1.3 indexes open unchanged. Phase 1.3 binaries ignore
  generations and replay the side log (ARCHITECTURE.md §14).

## 3. P0-A: checkpoint safety audit

Full audit: AUDIT.md §Phase 1.4.

| ID | Kind | Summary | Regression evidence |
|---|---|---|---|
| F1 | defect | A second `Index` instance ran writer recovery, truncating a side log that the writer was still appending to, and wrote checkpoints. | `non_writer_instance_never_truncates_an_in_flight_side_log`, `non_writer_instance_never_writes_checkpoints`, both failing on `4355268` |
| F2 | defect | Leftover temporary checkpoints were never removed. | `writer_removes_temporary_checkpoint_leftovers_after_a_crash`, failing on `4355268` |
| F3 | by analysis | Rename over a mapped checkpoint fails on Windows. | fixed by construction. Windows compile-only. |
| F4 | by analysis | The mmap SAFETY claim was overstated for external truncation. | qualified (U1, I-IX2) |
| F5 | by analysis | Replay buffer proportional to the uncovered tail. | `side_log` fuzz target |
| F7 | by analysis | HTTP intake was unbounded. | bounded (I-B2); P1-C |
| H1 | defect (dependency) | `tiny_http` pool stranded new keep-alive connections behind open ones (30 s stalls in P1-C run 1). | `http_conn_burst` fails before the fix (4 of 8 stranded) and passes 10/10 after it. `h1-conn-burst.txt`: 14/80 rounds before, 0/80 after. |

Platform semantics: CONCURRENCY.md §5. On POSIX an unlinked mapped file stays valid. On
Windows a delete of a mapped file fails and the writer retries at the next GC. Windows was not
executed (PORTABILITY.md).

## 4. P0-B: resource governance

### B2 — Phase 1.3 churn workload, 5 alternating reps (warm page cache)

Method: `bench/p14/churn_reps.sh` (8 namespaces × 150 queries, round-robin, cache 2). Each
binary has its own copy of the scale store (plan amendment M2). Hit lists are compared by
sha256 across all runs, and the candidate is also compared against cache 64.

| binary | rep | p50 ms | p95 ms | p99 ms | peak RSS (VmHWM) MiB | cgroup peak MiB | differing hit lists vs cache-64 | hit-list sha256 |
|---|---|---|---|---|---|---|---|---|
| base | 1 | 5.13 | 11.57 | 17.71 | 218 | 1150 | — | `7265410b0a56` |
| cand | 1 | 4.97 | 10.57 | 16.22 | 221 | 173 | 0 | `7265410b0a56` |
| base | 2 | 4.84 | 10.48 | 15.95 | 224 | 175 | — | `7265410b0a56` |
| cand | 2 | 4.64 | 9.57 | 14.97 | 223 | 175 | 0 | `7265410b0a56` |
| base | 3 | 4.76 | 9.86 | 16.17 | 218 | 168 | — | `7265410b0a56` |
| cand | 3 | 4.75 | 9.92 | 15.79 | 224 | 176 | 0 | `7265410b0a56` |
| base | 4 | 4.77 | 9.97 | 16.04 | 229 | 180 | — | `7265410b0a56` |
| cand | 4 | 4.61 | 9.64 | 15.62 | 234 | 186 | 0 | `7265410b0a56` |
| base | 5 | 4.69 | 9.99 | 15.20 | 227 | 178 | — | `7265410b0a56` |
| cand | 5 | 4.57 | 9.85 | 14.32 | 222 | 173 | 0 | `7265410b0a56` |

base: p95 median 9.99 ms (range 9.86-11.57); peak RSS max 229 MiB

cand: p95 median 9.85 ms (range 9.57-10.57); peak RSS max 234 MiB

The base rep 1 cgroup peak (1,150 MiB) includes page cache charged while the store was first read. The cgroup counts page cache, so it is not a heap figure.

**FAIL**, because rep 1 has p95 10.57 ms, above the 10 ms threshold. No regression is measured
against the baseline. In paired reps the candidate is faster in 4 of 5, and its median is 9.85
ms against 9.99. The Phase 1.3 code itself measures a median p95 of 9.99 ms on this host,
against 8.98 ms in the Phase 1.3 session. The first rep of both binaries is the slowest. Peak
RSS (pass) and hit-list identity (pass, the same sha256 in all 10 runs) hold. Under a cold page
cache (amendment M1, supplementary), p95 is 10.98–13.85 ms for the candidate and 10.21–15.50 ms
for the baseline.

**Confirmatory B2 on the final binary** (`nmm-h1`, `74aac07b`: admission wait plus the H1 fix;
same method; a nice-19 Miri job shared the CPUs). Run after the gate. It does not replace
the gate run, and the gate verdict stays FAIL.

| binary | rep | p50 ms | p95 ms | p99 ms | peak RSS (VmHWM) MiB | cgroup peak MiB | differing hit lists vs cache-64 | hit-list sha256 |
|---|---|---|---|---|---|---|---|---|
| base | 1 | 5.60 | 12.21 | 19.90 | 238 | 1176 | — | `7265410b0a56` |
| cand | 1 | 5.23 | 12.27 | 18.80 | 225 | 1120 | 0 | `7265410b0a56` |
| base | 2 | 4.67 | 10.42 | 16.36 | 226 | 176 | — | `7265410b0a56` |
| cand | 2 | 4.61 | 9.90 | 15.94 | 226 | 178 | 0 | `7265410b0a56` |
| base | 3 | 4.20 | 9.71 | 14.57 | 228 | 178 | — | `7265410b0a56` |
| cand | 3 | 4.46 | 10.14 | 15.55 | 227 | 179 | 0 | `7265410b0a56` |
| base | 4 | 4.21 | 9.94 | 15.97 | 226 | 178 | — | `7265410b0a56` |
| cand | 4 | 3.90 | 9.27 | 14.31 | 235 | 186 | 0 | `7265410b0a56` |
| base | 5 | 3.71 | 8.83 | 14.07 | 227 | 177 | — | `7265410b0a56` |
| cand | 5 | 3.99 | 8.95 | 15.28 | 235 | 186 | 0 | `7265410b0a56` |

base: p95 median 9.94 ms (range 8.83-12.21); peak RSS max 238 MiB

cand: p95 median 9.90 ms (range 8.95-12.27); peak RSS max 235 MiB

The final binary's median p95 is 9.90 ms against 9.94 ms for the baseline. Both binaries have
2 of 5 reps above 10 ms, so the 10 ms threshold sits inside this host's run-to-run spread (8.8–12.3
ms) for both the Phase 1.3 code and the final code. Hit lists are identical in all 10 runs
(`b2-confirm-final.tar.gz`).

### B3 — budget sweep

`bench/p14/sweep.py`: binary `cd3598eb`, budgets 64/128/256/512 MiB, working sets 2×/4×/8× the
budget in charged bytes, 5 patterns, 1,000 queries, 4 clients, `max_open` 128, admission wait
100 ms, read-only server. Partitions larger than the budget are excluded. At 64 MiB that
excludes `nebius5_11` (71.7 MiB) and `swezero4_9` (80.6 MiB). Larger working sets use
hard-linked replicas (amendment M3). Replica cells measure the invisible-candidate search path
(AUDIT O1), so their latency and 503 counts are not representative of real namespaces.

| budget MiB | WS × | WS ns (replicas) | pattern | p50 ms | p95 ms | p99 ms | ok | 503 | budget peak MiB | samples > budget | waits | VmHWM MiB |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 64 | 2 | 5 (0) | uniform | 5.2 | 27.0 | 41.7 | 1000 | 0 | 63.9 | 0/22 | 175 | 221 |
| 64 | 2 | 5 (0) | zipf | 3.5 | 19.6 | 36.1 | 1000 | 0 | 63.9 | 0/22 | 139 | 237 |
| 64 | 2 | 5 (0) | bursty | 1.9 | 8.6 | 14.1 | 1000 | 0 | 63.9 | 0/19 | 6 | 299 |
| 64 | 2 | 5 (0) | adversarial | 5.4 | 30.9 | 46.2 | 1000 | 0 | 63.9 | 0/22 | 258 | 214 |
| 64 | 2 | 5 (0) | roundrobin | 5.7 | 36.4 | 44.9 | 200 | 0 | 63.9 | 0/6 | 50 | 214 |
| 64 | 4 | 10 (4) | uniform | 9.0 | 149.8 | 190.5 | 883 | 117 | 63.9 | 0/22 | 165 | 334 |
| 64 | 4 | 10 (4) | zipf | 7.8 | 158.1 | 272.0 | 921 | 79 | 63.9 | 0/22 | 121 | 314 |
| 64 | 4 | 10 (4) | bursty | 7.9 | 288.8 | 379.6 | 999 | 1 | 63.9 | 0/22 | 13 | 378 |
| 64 | 4 | 10 (4) | adversarial | 30.7 | 267.6 | 336.3 | 732 | 268 | 63.9 | 0/22 | 219 | 324 |
| 64 | 4 | 10 (4) | roundrobin | 25.5 | 232.8 | 332.4 | 316 | 84 | 63.9 | 0/10 | 92 | 325 |
| 64 | 8 | 17 (11) | uniform | 51.8 | 297.1 | 370.4 | 693 | 307 | 63.9 | 0/22 | 184 | 353 |
| 64 | 8 | 17 (11) | zipf | 8.6 | 185.0 | 322.4 | 868 | 132 | 63.9 | 0/22 | 165 | 318 |
| 64 | 8 | 17 (11) | bursty | 29.7 | 422.8 | 540.5 | 989 | 11 | 63.9 | 0/22 | 16 | 400 |
| 64 | 8 | 17 (11) | adversarial | 66.6 | 274.0 | 350.0 | 590 | 410 | 63.9 | 0/22 | 243 | 350 |
| 64 | 8 | 17 (11) | roundrobin | 36.6 | 258.4 | 329.5 | 460 | 220 | 63.9 | 0/15 | 155 | 321 |
| 128 | 2 | 7 (0) | uniform | 10.9 | 36.0 | 57.3 | 1000 | 0 | 127.6 | 0/22 | 153 | 251 |
| 128 | 2 | 7 (0) | zipf | 6.4 | 26.9 | 40.4 | 1000 | 0 | 127.6 | 0/22 | 63 | 265 |
| 128 | 2 | 7 (0) | bursty | 4.0 | 18.0 | 29.1 | 1000 | 0 | 127.6 | 0/22 | 2 | 372 |
| 128 | 2 | 7 (0) | adversarial | 13.2 | 44.3 | 64.9 | 1000 | 0 | 127.6 | 0/22 | 293 | 233 |
| 128 | 2 | 7 (0) | roundrobin | 14.9 | 46.4 | 62.0 | 280 | 0 | 127.6 | 0/7 | 72 | 226 |
| 128 | 4 | 14 (6) | uniform | 27.3 | 505.2 | 635.5 | 839 | 161 | 127.9 | 0/22 | 150 | 419 |
| 128 | 4 | 14 (6) | zipf | 8.9 | 321.5 | 609.9 | 926 | 74 | 127.9 | 0/22 | 88 | 402 |
| 128 | 4 | 14 (6) | bursty | 17.7 | 672.0 | 803.5 | 996 | 4 | 127.2 | 0/22 | 4 | 499 |
| 128 | 4 | 14 (6) | adversarial | 57.9 | 782.0 | 1047.8 | 635 | 365 | 127.6 | 0/22 | 160 | 418 |
| 128 | 4 | 14 (6) | roundrobin | 47.5 | 725.4 | 953.5 | 425 | 135 | 127.6 | 0/13 | 78 | 414 |
| 128 | 8 | 24 (16) | uniform | 108.8 | 881.7 | 1283.2 | 609 | 391 | 127.9 | 0/22 | 106 | 414 |
| 128 | 8 | 24 (16) | zipf | 15.0 | 659.9 | 1041.3 | 854 | 146 | 127.9 | 0/22 | 86 | 399 |
| 128 | 8 | 24 (16) | bursty | 167.9 | 1410.3 | 1856.0 | 985 | 15 | 127.6 | 0/22 | 3 | 540 |
| 128 | 8 | 24 (16) | adversarial | 98.4 | 883.2 | 1099.3 | 468 | 532 | 127.9 | 0/22 | 150 | 425 |
| 128 | 8 | 24 (16) | roundrobin | 98.1 | 918.5 | 1315.9 | 540 | 420 | 127.6 | 0/21 | 134 | 418 |
| 256 | 2 | 14 (6) | uniform | 36.0 | 1114.8 | 1527.4 | 998 | 2 | 256.0 | 0/22 | 1 | 500 |
| 256 | 2 | 14 (6) | zipf | 8.8 | 608.0 | 1229.2 | 999 | 1 | 255.9 | 0/22 | 0 | 487 |
| 256 | 2 | 14 (6) | bursty | 26.8 | 1012.3 | 1427.1 | 1000 | 0 | 255.6 | 0/22 | 0 | 680 |
| 256 | 2 | 14 (6) | adversarial | 43.6 | 1056.3 | 1530.4 | 1000 | 0 | 255.9 | 0/22 | 8 | 495 |
| 256 | 2 | 14 (6) | roundrobin | 42.0 | 1153.1 | 1443.0 | 560 | 0 | 255.6 | 0/13 | 6 | 502 |
| 256 | 4 | 24 (16) | uniform | 126.5 | 1529.9 | 1921.4 | 932 | 68 | 255.9 | 0/22 | 28 | 531 |
| 256 | 4 | 24 (16) | zipf | 15.6 | 895.1 | 1398.0 | 984 | 16 | 255.9 | 0/22 | 5 | 511 |
| 256 | 4 | 24 (16) | bursty | 142.0 | 1215.2 | 1576.3 | 1000 | 0 | 255.0 | 0/22 | 0 | 724 |
| 256 | 4 | 24 (16) | adversarial | 120.8 | 1419.9 | 1957.3 | 807 | 193 | 255.9 | 0/22 | 75 | 539 |
| 256 | 4 | 24 (16) | roundrobin | 175.9 | 1670.7 | 1952.0 | 869 | 91 | 255.8 | 0/21 | 64 | 531 |
| 256 | 8 | 48 (40) | uniform | 308.0 | 1543.5 | 2038.1 | 917 | 83 | 255.9 | 0/22 | 44 | 563 |
| 256 | 8 | 48 (40) | zipf | 20.0 | 1092.0 | 1647.9 | 968 | 32 | 255.9 | 0/22 | 18 | 522 |
| 256 | 8 | 48 (40) | bursty | 194.1 | 1374.7 | 1800.1 | 1000 | 0 | 255.3 | 0/22 | 0 | 800 |
| 256 | 8 | 48 (40) | adversarial | 248.0 | 1291.3 | 1655.2 | 777 | 223 | 255.6 | 0/22 | 68 | 553 |
| 256 | 8 | 48 (40) | roundrobin | 308.8 | 1447.6 | 1916.3 | 913 | 87 | 255.8 | 0/22 | 51 | 528 |
| 512 | 2 | 24 (16) | uniform | 108.0 | 1513.2 | 1948.9 | 1000 | 0 | 512.0 | 0/22 | 0 | 750 |
| 512 | 2 | 24 (16) | zipf | 8.0 | 952.0 | 1538.6 | 1000 | 0 | 511.6 | 0/22 | 0 | 734 |
| 512 | 2 | 24 (16) | bursty | 172.0 | 1394.9 | 1827.0 | 1000 | 0 | 500.8 | 0/22 | 0 | 1112 |
| 512 | 2 | 24 (16) | adversarial | 133.7 | 1448.0 | 1915.4 | 1000 | 0 | 511.6 | 0/22 | 0 | 688 |
| 512 | 2 | 24 (16) | roundrobin | 136.2 | 1424.0 | 1850.3 | 960 | 0 | 511.8 | 0/21 | 0 | 735 |
| 512 | 4 | 48 (40) | uniform | 182.3 | 959.7 | 1259.1 | 998 | 2 | 511.8 | 0/22 | 0 | 754 |
| 512 | 4 | 48 (40) | zipf | 8.2 | 722.2 | 1047.7 | 996 | 4 | 512.0 | 0/22 | 0 | 771 |
| 512 | 4 | 48 (40) | bursty | 109.1 | 805.8 | 1117.5 | 1000 | 0 | 510.8 | 0/22 | 0 | 1118 |
| 512 | 4 | 48 (40) | adversarial | 223.0 | 953.2 | 1222.9 | 952 | 48 | 512.0 | 0/22 | 0 | 768 |
| 512 | 4 | 48 (40) | roundrobin | 212.2 | 1042.8 | 1354.0 | 1000 | 0 | 511.8 | 0/22 | 0 | 757 |
| 512 | 8 | 95 (87) | uniform | 211.9 | 827.0 | 1049.7 | 997 | 3 | 511.9 | 0/22 | 0 | 780 |
| 512 | 8 | 95 (87) | zipf | 8.0 | 480.4 | 690.8 | 1000 | 0 | 511.9 | 0/22 | 0 | 721 |
| 512 | 8 | 95 (87) | bursty | 141.7 | 498.0 | 688.3 | 1000 | 0 | 511.4 | 0/22 | 0 | 1070 |
| 512 | 8 | 95 (87) | adversarial | 174.2 | 634.3 | 764.1 | 1000 | 0 | 511.9 | 0/22 | 0 | 842 |
| 512 | 8 | 95 (87) | roundrobin | 161.6 | 609.8 | 750.4 | 1000 | 0 | 511.7 | 0/22 | 0 | 751 |

Total samples above budget: 0. Every cell's peak <= limit: True.

**PASS**: no sample was over budget, and every peak was ≤ its limit. In the cells without
replicas (64 MiB and 128 MiB at 2×) there were 0 rejections. The exploratory sweep without the
admission wait had 7–44 % rejections in those cells, so the wait turns rejections into
latency: p95 went from 9–13 ms for the requests that were served to 9–46 ms for all of them.
RSS exceeds the cache budget (up to 1.1 GiB at 512 MiB, bursty), because Tantivy mmaps and
reader heap are not charged (RESOURCE_MODEL.md R-B1 and R-B2). The budget bounds what NMM
retains. It is not a process memory limit.

### B4 — sustained churn

`bench/p14/churn.py`: binary `nmm-f7fb801`, the B2 workload (8 namespaces, cache 2, 2 clients)
run for 1,500 s on `scale-cand`. RSS and budget sampled every 5 s (301 samples), and
`bench/p14/b4_verdict.py` applies the statistic fixed in plan amendment M5.

| measure | value |
|---|---|
| queries served | 340,692 (all HTTP 200) |
| RSS, 10–20 % window | max 223.9 MiB, mean 213.2 MiB |
| RSS, last 10 % | max 229.9 MiB, mean 215.7 MiB |
| growth (max vs max) | **+6.1 MiB** (limit +16 MiB) |
| VmHWM / cgroup peak | 252.0 MiB / 192.4 MiB |
| budget samples over limit | 0 of 301 |
| latency p50 / p95 / p99 | 7.20 / 20.41 / 31.92 ms |

**PASS.** Latency is reported for context only: two nice-19 jobs (Miri and the index model)
shared the 4 vCPUs during this run, so p95 is not comparable to B2. The RSS statistic does not
depend on CPU contention. Raw data: `b4/sustained.json.gz`, `b4/verdict.json`.

### B5 — cgroup peak

Each server runs in its own cgroup v1 memory group. `memory.max_usage_in_bytes` counts page
cache that the group itself faulted in. Pages already cached by an earlier process are charged
to that process's group. B2 warm runs therefore show 168–186 MiB in the cgroup, below VmHWM
(221–234 MiB, which counts mapped pages already in the page cache). Cold runs show about
1.2 GiB, which includes the page-cache refill. Both numbers are reported for every run.

## 5. P0-C: deterministic correctness lab

### C1 — reference models

- **Store model** (`crates/nmm-core/tests/model.rs`): random transactions, snapshots, pins,
  compaction, GC and reopen, checked against an in-memory reference after every step.
  - About 1 in 6 commits runs under an injected fault (ENOSPC or EIO) at one of 7 commit
    boundaries.
  - After a failed commit the store is reopened, and the outcome must be exactly the previous
    state or the full transaction (ambiguity allowed only after publication).
  - **Seeds 0–9,999 all pass**: 4 shards × 2,500, 2,262–2,287 s each, at nice 19 alongside
    other jobs (`bench-results/p1.4/correctness/model-shards.txt`).
  - The first attempt at this run died with ENOSPC (environmental, REGRESSIONS.md) and was
    repeated in full.
- **Index model** (`crates/nmm-index/tests/model_index.rs`): random batches of puts and deletes
  across 3 namespaces. Each run includes:
  - faults at the 3 update points and 4 checkpoint points, then a retry;
  - reopen with random `max_open` (1–3) and checkpoint policies;
  - compaction, GC and `verify_checkpoints`.

  The oracle is a fresh rebuild, compared on sorted hit sets with k = 1,000.
  - **Seeds 0–323 pass**: the default 24 (151 s) plus 300 more (`NMM_INDEX_MODEL_FIRST_SEED=24`,
    976 s, nice 19).
  - The index model has no preregistered seed count. The 10,000-seed gate applies to the
    store model. Each index seed is far more expensive (a Tantivy rebuild per check), and 324
    seeds is what fitted the session.

### C2 — Loom

`RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3`, on the production `PartCache` and `Budget`
code through the `sync.rs` shim. The five models:
- `loom_single_flight_opens_once`
- `loom_evicted_but_held_is_revived_not_duplicated`
- `loom_budget_admission_never_overcommits`
- `loom_charges_conserve_budget`
- `loom_discard_races_with_get`

All pass. Three mutations validate the models: removing the gate, letting admission go up to
2× the limit, and removing revive. Each makes the targeted model fail
(`bench-results/p1.4/correctness/loom.txt`). Limits: Tantivy, file I/O, the sleep in the
admission wait, and `Arc`/`Weak` internals are not modelled.

### C3 — Miri

`cargo +nightly miri test` (nightly 2026-12-10, Stacked Borrows, `-Zmiri-disable-isolation`) on
the scoped modules of plan gate C3 (`bench-results/p1.4/correctness/miri.txt`; logs in
`miri-logs.tar.gz`).
- **`nmm-core`:** record, manifest, segment and fault tests: **5/5 pass**.
  `segment::tests::write_parse_roundtrip` is *unsupported*: zstd is C code reached through FFI.
- **`nmm-index`:** budget (1), cache (2) and side-table checkpoint tests (4): **7/7 pass**. That
  covers checkpoint write, parse on heap bytes, generation load and rebase, the mutation
  parser test, and corrupt-header rejection with log replay.

Three adjustments were needed. Each applies only under `cfg(miri)` and leaves native behaviour
unchanged:
1. `sync_dir` skips the directory fsync, which Miri does not support.
2. `verify_body` hashes on one thread (`update` instead of `update_rayon`, same digest).
3. Two tests use fewer seeds (3 instead of 40) and a sparser corruption stride (61 instead of
   7) so the interpreter can finish them.

**Third-party finding (not NMM code).** With `update_rayon`, Miri's Stacked Borrows reported UB
inside `crossbeam-epoch` 0.9.21 (`Local::element_of`), reached through rayon. Under Tree
Borrows the run got past that point with only an integer-to-pointer-cast warning, but did not
finish in 2 h. The report is recorded as risk R-12, not triaged further.

**Not under Miri:** `chunker`/`hash` (> 9 min on one multi-MB test), the zstd codec (FFI),
Tantivy, and the file-system and S3 backends. Fuzzing with ASan covers the parsers and codecs
natively (§C4).

**PASS** on the scoped modules, with the exclusions and the third-party report listed above.

### C4 — fuzzing

`fuzz/` (a separate cargo workspace, nightly cargo-fuzz with libFuzzer and **AddressSanitizer**)
has 7 targets. Each has a differential or invariant oracle, not just "does not crash":
- `checkpoint`: parser validation, and agreement between the heap and mapped paths.
- `side_log`: streaming replay equals one-shot replay, on arbitrary splits.
- `manifest`, `segment`, `record`: decoding never panics, and decode-encode round-trips.
- `codec`: compress, then decompress (and decompress a prefix) equals the input, with
  `MAX_FRAME` limits.
- `range`: `read_range`/`read_fragment` equal a slice of the original, including with a wrong
  expected hash.

Seeds come from the engine itself (`gen_seeds`). The run was 30 minutes per target, 4 lanes
in parallel at nice 19 (`bench/p14/fuzz_campaign.sh`). Corpora and logs are in
`correctness/fuzz-corpora.tar.gz` and `fuzz-logs.tar.gz`.

| target | runs | seconds | exec/s | cov | ft | corpus | new units | peak RSS MB | outcome |
|---|---|---|---|---|---|---|---|---|---|
| checkpoint | 39,424,699 | 1801 | 21890 | 259 | 366 | 41 (66Kb) | 12 | 478 | ok |
| codec | 31,363,935 | 1801 | 17414 | 166 | 179 | 7 (43b) | 0 | 114 | ok |
| manifest | 64,750,046 | 1801 | 35952 | 922 | 1932 | 159 (57Kb) | 194 | 538 | ok |
| range | 3,219,222 | 1801 | 1786 | 2835 | 3691 | 35 (273b) | 1 | 435 | ok (LSan report at exit: intentional fixture leak) |
| record | 49,679,521 | 1801 | 27584 | 552 | 2140 | 521 (98Kb) | 1825 | 583 | ok |
| segment | 90,540,545 | 1801 | 50272 | 293 | 438 | 30 (20Kb) | 22 | 249 | ok |
| side_log | 7,300,970 | 1801 | 4053 | 421 | 1721 | 279 (106Kb) | 695 | 537 | ok |

**PASS**: every target ran ≥ 1,800 s with 0 crashes, 0 ASan errors and 0 oracle failures,
about 286M executions in total.
- `range` raised one LeakSanitizer report at process exit. It is the target's deliberately
  leaked fixture (a `TempDir` held in a `OnceLock`), not engine code, and the campaign script
  now turns leak detection off for that target.
- **Coverage plateaus:** `range` (input = one (offset, length) pair against one object) and
  `codec` (0 new units) saturate in the first seconds. They work as random differential
  testing, not as exploration (risk R-6).

### C5 — sanitizers

**TSan** (`-Zsanitizer=thread`, nightly `-Zbuild-std`, C code built with `-fsanitize=thread`,
`--no-fail-fast`, 4 test threads, `NMM_MODEL_SEEDS=8`, `NMM_INDEX_MODEL_SEEDS=4`). Scope:
`nmm-core` lib, `store` and `model`; `nmm-index` lib, `index`, `lifecycle`, `model_index` and
`regressions_p14`.
- Every binary passes, 59 tests in all: core lib 16, model 1, store 16; index lib 11, index 6,
  lifecycle 5, model_index 1, regressions_p14 3.
- 8 data-race reports. All 8 are in the `oneshot` 0.1.13 crate (`lib.rs:668/1327/1472`),
  reached from Tantivy's `FutureResult::wait` in its indexing workers. `oneshot` synchronizes
  with atomic fences, which TSan does not model (RESEARCH R14-8), so they are classified as
  false positives. No report has an NMM frame as the racing access.
- One defect surfaced, in the test oracle: the concurrent lifecycle test compared hit lists in
  tie order, and Tantivy's tie order depends on segment layout. The test now uses a tie-aware
  canonical comparison (REGRESSIONS.md).
- Logs: `correctness/tsan-full.log.gz` (gate run) and `correctness/tsan.log.gz` (first run,
  which stopped at the first failing binary).

**ASan:** covered by the 7 fuzz targets (§C4), which run with AddressSanitizer: 0 errors. The
regular test suite was not run under ASan.

**PASS**, with the caveat that the `oneshot` reports are classified by analysis. They were not
proven benign by a TSan run with them suppressed.

### C6 — SIGKILL at instrumented commit boundaries

FAILURE_MODEL.md §3 has the method and the full table. The main campaign used 14 points ×
hits {1, 3, 10}:
- 37/42 kills landed;
- 95,115 acknowledged PUTs, **0 lost**;
- 10 unacknowledged writes became durable (ambiguous, all after publication);
- verify gave 0 errors before and after GC;
- the index caught up, with 0 sampled tokens missing.

A harness defect was found and fixed: it had counted durable unacknowledged writes as lost
(REGRESSIONS.md).

**Checkpoint supplement** (binary `74aac07b`). The 5 checkpoint kills the main campaign missed
were all late hits: checkpoint cadence slows as the side log grows. The 4 checkpoint points
were therefore re-run from a fresh store per point (`--fresh-store-per-point`), hits {1, 3, 10},
4 writers, 60 s kill window:
- **12/12 kills landed**;
- 42,701 acknowledged PUTs, **0 lost**;
- 4 unacknowledged writes became durable (ambiguous, at `index.ckpt.after_rename`, where the
  store commit is already published);
- 0 verify errors before and after GC;
- the index caught up in every run, with 0 sampled tokens missing.

Together with the main campaign, **every one of the 14 instrumented points was killed at every
targeted hit**. Raw data: `correctness/sigkill-ckpt.json.gz`.

## 6. P1

### P1-A — decomposition
`nmm-index`:
- `cache.rs` (generic `PartCache<V>`, which made Loom possible);
- `budget.rs`;
- `sync.rs`.

`nmm-core`: `fault.rs`. `lib.rs` keeps search and update.

The lock order is in CONCURRENCY.md §2. `store.rs` was not split (ENGINEERING.md §5). No
format change.

### P1-B — storage I/O characterization

`bench/p14/fio.sh` (fio 3.36, 5 reps, on the ext4 filesystem that holds the stores) and
`bench/p14/ioprobe.py` (5 reps; the syscall sequences of NMM's commit path, which fio cannot
express). Figures are min / median / max over the reps. Raw data: `bench-results/p1.4/fio.tar.gz`.

| job (NMM path) | throughput | latency |
|---|---|---|
| fio `seqwrite-1m`, buffered, end fsync (segment and pack writes) | 488 / 1,538 / 1,766 MiB/s | clat p99 578 µs (median rep) |
| fio `append-fdatasync`, 4 KiB (side log, small commits) | 9,526 / 9,942 / 11,571 IOPS | fdatasync p50 78–96 µs, p99 132–181 µs |
| fio `randread-4k-direct`, QD1 (cold chunk reads) | 23,712 / 25,166 / 26,003 IOPS | clat p50 37–40 µs, p99 64–73 µs |
| fio `randread-4k-qd16`, libaio (concurrent cold readers) | 154.5k / 156.9k / 178.1k IOPS | clat p50 73–86 µs, p99 226–264 µs |
| fio `randwrite-4k-direct` (reference only, no NMM path) | 21,841 / 24,110 / 24,746 IOPS | clat p99 69–78 µs |
| probe `append_fsync` (4 KiB + fdatasync) | — | p50 86–100 µs, p99 139–218 µs |
| probe `publish_link` (tmp + fsync + link + unlink + dir fsync; manifest `create_if_absent`) | — | p50 192–325 µs, p99 281–786 µs |
| probe `publish_rename` (tmp + fsync + rename + dir fsync; `put_file`, checkpoints) | — | p50 215–266 µs, p99 332–854 µs |
| probe cold / warm 4 KiB pread | — | cold p50 37–49 µs; warm p50 1.0–1.3 µs |

Findings [measured]:
- **Durability is cheap here, and suspiciously so.** An fdatasync takes about 90 µs, which
  points to a virtualized disk whose flush is acknowledged by a host-side cache. The
  durability tested in this phase (C6 SIGKILL) is crash-of-process durability. Power-loss
  durability depends on the host honouring flushes, which cannot be verified from inside the
  VM (risk R-7).
- **I/O is not the bottleneck of the measured workloads.** A publication costs about 0.2–0.3
  ms against B2's p95 of about 10 ms. P1-C ran about 16,700 group commits in 18 minutes, so
  the per-commit cost is dominated by writing the full manifest (0.75–1.5 MB, AUDIT O4), not
  by the fsyncs.
- **Cold reads cost about 40× warm reads** (≈ 45 µs against ≈ 1.2 µs). That matches the
  cold-cache B2 supplement, which is 1–4 ms slower at p95 than warm.
- Sequential write throughput varies widely between reps (488–1,766 MiB/s), as expected of a
  shared virtual disk. A single run is not a capacity figure.

No `perf` or PMU is available, so these are wall-clock measurements only (risk R-8).

### P1-C — open-loop load

`bench/p14/openloop_runs.sh`: searches over `source,trajs,swezero` (refs only, k = 10) plus a
2 % PUT mix, on `scale-ol` (its own index copy), with `serve --threads 8` and the default
limits (`--queue-depth 256`, `--deadline-ms 5000`). Capacity is closed-loop at concurrency 32.
Each cell then runs 30 s open-loop at a fixed rate, with latency measured from each request's
*scheduled* time, so client-side queueing counts. One rep per cell: this is a
characterization, not a comparative claim.

**Run 1 (`1c6a8203`) found a defect.** Single searches took 29.8–30.0 s (38–40 s at 120 %) in
4 cells at 50–100 % load, while p99.9 stayed ≤ 55 ms. The cause was tiny_http's connection
pool (AUDIT **H1**), now fixed with a regression test. Run 1 is archived as `p1c-r1.tar.gz`.
A first attempt at run 2 filled the disk with superseded manifests (AUDIT O4) and was
discarded.

**Run 2 (`74aac07b`, the H1 fix): capacity 1,250 req/s.** Search latency in ms; "served" is
successful requests per second.

| load | conc. | served/s | p50 | p95 | p99 | p99.9 | max |
|---|---|---|---|---|---|---|---|
| 25 % | 8 / 32 / 64 / 128 | 312 | 1.5–1.7 | 6.4–6.7 | 13.1–14.4 | 22.7–26.3 | 35.6–41.5 |
| 50 % | 8 / 32 / 64 / 128 | 625 | 2.1–2.2 | 10.0–10.6 | 18.0–19.5 | 28.3–35.7 | 37.6–90.0 |
| 75 % | 8 / 32 / 64 / 128 | 937 | 3.1–3.9 | 14.1–19.6 | 22.5–32.2 | 35.7–47.3 | 52.4–67.4 |
| 100 % | 8 | 1,226 | 187 | 549 | 588 | 598 | 613 |
| 100 % | 32 / 64 / 128 | 1,247 | 20–126 | 130–262 | 148–279 | 160–295 | 174–308 |
| 120 % | 8 / 32 / 64 / 128 | 1,228–1,300 | 2,223–3,745 | 4,371–6,412 | 4,505–6,571 | 4,599–6,629 | 4,615–6,640 |
| 200 % | 128 | 1,318 | 13,888 | 25,471 | 26,612 | 26,873 | 26,913 |
| 50 % after 200 % | 32 | 625 | 1.8 | 8.6 | 16.4 | 28.2 | 46.2 |
| 25 % | 1 | 312 | 1.8 | 10.5 | 20.9 | 32.2 | 35.9 |
| ≥ 50 % | 1 | 502–523 | — | — | — | — | — |

Findings [measured]:
- **Below capacity (25–75 %), concurrency 8–128:** p99 ≤ 32 ms, and the largest single
  latency is ≤ 90 ms. Every request was answered with 200, with no errors.
- **At and above capacity, goodput holds.** At 120 % and 200 % the server still serves
  1,228–1,318 req/s, so there is no congestion collapse. Latency grows with the backlog, as an
  open-loop schedule must.
- **Recovery is immediate.** The 50 % cell right after the 200 % burst is as fast as the
  25–50 % cells (p99 16.4 ms).
- **No 503 at any load (AUDIT O5).** The intake queue peaked at 122 of 256, because at most
  128 connections were open. The backlog therefore built up client-side, as scheduled-time
  latency. The bounded queue limits server memory, but shedding only starts once more
  requests are in flight than `--queue-depth` (risk R-11).
- **Concurrency 1** serves at most about 510 req/s (one request at a time, about 2 ms each),
  so the 50 %+ cells at c = 1 are client-bound. They are listed for completeness.
- In every slow request logged in run 2, server time was ≤ 140 ms. The rest was queueing
  behind the schedule.

Raw data: `bench-results/p1.4/p1c-r2.tar.gz` (per-cell JSON with slow-request records, server
metrics, the run log).

### P1-D — scale and competitors
**NOT-RUN.**
- The exact 5.53M corpus was reproduced (5,529,677 fragments / 7,778,655 occurrences, AUDIT.md
  §Phase 1.4).
- 10M unique fragments would need about 4.5M more fragments from additional SWE-Zero shards:
  about 6 GiB more downloads, and several hours of single-host ingest and indexing on 4 vCPUs.
  That did not fit in the session's disk allowance next to the B3 stores, and the P0 work took
  priority.
- Competitive engines (Lucene, Restic, Borg, Xet) are not installed.
- LongMemEval was not repeated, because Phase 1.4 changes no ranking code. Ranking preservation
  is shown instead by identical hit-list hashes in B2.

### P1-E — remote and portability
- **Real R2/S3: BLOCKED.** No authorized credentials or bucket were provided, and none were
  looked for. The S3 emulator tests pass (`s3_emulated.rs`).
- Portability (PORTABILITY.md §Phase 1.4, `bench-results/p1.4/portability.txt`):
  - x86_64 Linux: native, the full suite.
  - **aarch64 Linux** (cross-compiled, run under qemu-user): **77 passed, 0 failed.** This
    includes `lifecycle` and `regressions_p14`. The 2 `s3_real` tests count as passed but
    return early without credentials, so they did not really run. This run was on `f7fb801`,
    so the later `http_conn_burst` test is not included.
  - **x86_64 Windows (mingw):** all 13 test executables build. **Not executed**: Wine 9.0
    crashes on a hello-world.
  - macOS: not compiled (no SDK).

## 7. Risk register

| ID | Risk | Likelihood / impact | Mitigation / status |
|---|---|---|---|
| R-1 | External process truncates a mapped checkpoint (SIGBUS) | low / high (crash) | U1 qualified. `NMM_INDEX_NO_MMAP=1`. Index files are not meant to be edited. |
| R-2 | Windows checkpoint path never executed | medium / medium | Compiles. Generation design avoids rename-over-mapped. Needs a Windows runner. |
| R-3 | B2 latency margin: p95 ≈ 10 ms on this host | high / low | No regression against the baseline. The opens (1–4 ms warm) plus search dominate. Next: keep partitions hot under count pressure (admission by size) or a cheaper reader open. |
| R-4 | Tantivy mmaps and heap are uncharged (RSS > budget) | high / medium | Bounded by `max_open`. Deploy under cgroup `memory.max`. Charge Tantivy reader heap in a later phase. |
| R-5 | The same `Store` instance stays in conflict after an ambiguous commit error | low / medium (liveness) | Documented. Reopen on `Conflict` after an I/O error. |
| R-P1 | Search on a namespace with no visible fragments scans every candidate | medium / medium (latency, DoS-ish) | AUDIT O1. Short-circuit when the namespace has no live keys, or cap the widening. |
| R-6 | The fuzz `range` target plateaus at once (2-D input space) | — / low | It works as 3.2M random differential checks. A structure-aware target over multiple objects is the follow-up. |
| R-7 | Model and SIGKILL tests do not cover power loss with page-cache loss | — / medium | `power_loss.rs` (simulated) covers it. Real power-cut testing needs hardware. |
| R-8 | No PMU or `perf`: no counter-based profiles | — / low | Wall-clock and instrumentation only. Labelled as such. |
| R-9 | Disk growth under sustained writes: one full manifest per commit and no automatic GC in `serve` (AUDIT O4) | high / high (disk full, then PUT 500s) | `nmm gc --keep-manifests N` on a schedule (operator duty, now documented). Next: periodic GC in `serve`, or an incremental manifest (ARCHITECTURE R1). |
| R-10 | Vendored `tiny_http` fork (H1 fix) must be kept in step with upstream | medium / low | A single-function patch, and `http_conn_burst` guards it. Next: report upstream, or move to an HTTP stack with a bounded connection model. |
| R-11 | Load shedding starts only beyond `--queue-depth` requests in flight (AUDIT O5) | medium / medium | Size `--queue-depth` to at most the expected connection fan-in, or add a connection limit. |
| R-12 | Miri Stacked Borrows report in `crossbeam-epoch` 0.9.21, reached via rayon from BLAKE3 `update_rayon` (`verify_body`) | unknown / unknown (third-party) | Tree Borrows passed the point but did not finish. Next: re-run on a newer crossbeam-epoch, or hash on one thread in production too (`verify_checkpoints` is off the hot path). |

## 8. Reproduce

```
# baseline regression check
bench/p14/baseline_regressions.sh /path/to/worktree-of-4355268 bench-results/p1.4/baseline-regressions.txt
# B2 / B3 / B4 (stores per PHASE1.4_PLAN.md M2/M3)
bench/p14/churn_reps.sh BASE_BIN BASE_STORE CAND_BIN CAND_STORE OUT 5 CGROUP_PARENT
python3 -I bench/p14/sweep.py --bin CAND --base-store CAND_STORE --sweep-store NEW --out OUT --cgroup-parent CG
python3 -I bench/p14/churn.py --bin CAND --store CAND_STORE --cache 2 <8 corpora> --clients 2 --duration 1500 --out OUT
# C1 / C2 / C3 / C4 / C5 / C6
NMM_MODEL_SEEDS=2500 NMM_MODEL_FIRST_SEED={0,2500,5000,7500} cargo test --release -p nmm-core --test model
NMM_INDEX_MODEL_SEEDS=300 NMM_INDEX_MODEL_FIRST_SEED=24 cargo test --release -p nmm-index --test model_index
RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3 cargo test -p nmm-index --lib --release loom_
MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly miri test -p nmm-core --lib -- record:: manifest:: segment:: fault::
bench/p14/fuzz_campaign.sh 1 checkpoint segment   # one lane per CPU; see the script header
RUSTFLAGS=-Zsanitizer=thread cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu -p nmm-index --lib --test lifecycle --test index
python3 -I bench/p14/sigkill_points.py --bin BIN --out OUT --hits 1,3,10
# P1
bench/p14/openloop_runs.sh BIN STORE OUT 30 ; bench/p14/fio.sh DIR OUT 5 ; python3 bench/p14/ioprobe.py --dir DIR --out OUT
```
