# NMM — Phase 1.5 plan: architectural closure and operational resilience

Frozen **before any production code change** (session 7, 2026-12-11). Amendments are appended
as M1, M2, … with the reason and the time they were made, always before the run they govern.
Outcome: [PHASE1.5.md](PHASE1.5.md). Machine-readable verdicts: `bench-results/p1.5/acceptance.json`.

## 0. Baseline

| item | value |
|---|---|
| commit | `e8eeafa` = `origin/main` (Phase 1.4 merged as PR #5) |
| baseline binary | `nmm-base`, sha256 `409d14e9bc9da1bb452ed8d9d73212969c50c9683160588e3e3fd693eff70c25`, `cargo build --release` of `e8eeafa` with rustc 1.99.0 |
| baseline tests | `cargo test --workspace --release`: every test binary passes (`bench-results/p1.5/baseline-tests.txt`) |
| host | 4 vCPU, 15 GiB RAM, ext4 on a virtual disk, Linux 6.18, rustc 1.99.0 + nightly 2026-12-10 (Miri, sanitizers) |
| not available | real S3/R2 credentials, Windows and macOS hosts, PMU/`perf`, physical power cuts |

Phase 1.4 closed with 20 PASS, 1 FAIL (B2), 1 BLOCKED, 3 NOT-RUN. **B2's FAIL is historical and
stays FAIL.** Phase 1.5 evaluates its own latency criterion (P-NI below) independently.

## 1. Hypotheses (what we expect, written before measuring)

- **H1 (R-5).** After an error at or after the manifest publication attempt, the outcome can
  be decided from authoritative state: re-reading `manifest/<seq>` and comparing an operation
  identity recorded in it. On the local backend every error resolves to *committed* or
  *aborted*. On an object store a negative read is not final (R2 documents that a 404 does not
  exclude an in-flight PUT), so the outcome becomes final only by re-driving the *identical*
  conditional create with the same identity. The same `Store` instance can then commit again
  without a restart.
- **H2 (R-9).** Manifest bytes per commit are proportional to the number of segments, and in
  `serve` every group commit adds at least one segment, so cumulative manifest bytes grow
  quadratically with the number of commits. Merging *adjacent runs* of small segments, in
  manifest order, bounds the segment count without changing any on-disk format and without
  rewriting the catalog. Together with automatic GC this bounds obsolete storage and cuts
  physical bytes written per acknowledged byte by at least 5× in the P1-C write mix.
- **H3 (R-11).** Phase 1.4 saw no 503 because the load generator capped in-flight requests at
  its connection count. With a connection limit enforced at accept time, an open-loop client
  whose concurrency is not capped will receive 503 with `Retry-After` beyond capacity, and
  goodput will stay within 10 % of capacity at 200 % offered load.
- **H4 (R-12).** The `oneshot` TSan reports are an artefact of fence-based synchronization,
  which TSan does not model. They disappear when the fences are expressed as acquire loads,
  and Miri's data-race detector finds no race in a minimal reproducer. The `crossbeam-epoch`
  Stacked Borrows report is reproducible with 0.9.21 in a minimal rayon program.

## 2. Gates

Status values: PASS, FAIL, BLOCKED (infrastructure not available), NOT-RUN (not attempted, with
reason), PARTIAL (attempted, scope reduced; the reduction is stated). A gate fails if a
required measurement fails. A FAIL is never reclassified afterwards.

### P0 — correctness and operational risks (all mandatory for the core-consolidation GO)

| ID | Gate | Pass criterion |
|---|---|---|
| R5-1 | Ambiguous-commit regression | A test that, on one `Store` instance, injects an error at each commit boundary at or after the publication attempt, then commits again **without reopening**. It fails on `e8eeafa` and passes after the fix. The returned outcome must match the durable state read by a fresh instance. |
| R5-2 | Outcome classes | `commit` returns `Ok` (committed), `Error::Aborted` (nothing of this transaction is or will be published) or `Error::Indeterminate` (unknown; the store refuses further commits until it reconciles). No other error is returned after the publication attempt. Tested on the local backend and the S3 emulator, including a create whose response is lost and a create that lands after the client gave up. |
| R5-3 | Model, no reopen | Store model ≥ 10,000 seeds with fault injection, where a failed commit no longer reopens the store. 0 failures. |
| R9-1 | Reachability safety | Model gains segment-run merging and automatic maintenance steps (with pins, snapshots, GC at grace 0). ≥ 10,000 seeds, 0 failures. Fault injection at every merge I/O boundary converges. |
| R9-2 | Bounded obsolete storage | In a sustained write workload with maintenance on, obsolete bytes (superseded manifests plus unreferenced segments) stay below the bound computed from the configuration once maintenance reaches equilibrium. Total store growth is attributable to live data (logical growth), within 10 %. |
| R9-3 | Write amplification | Physical bytes written per acknowledged logical byte (from `/proc/<pid>/io`) in the P1-C write mix: candidate ≤ 1/5 of baseline. 5 alternating reps. |
| R9-4 | Disk pressure | (a) Writes are refused with 507 (not 500) below a configured free-space reserve or above a storage budget, and are accepted again once maintenance frees space. (b) ENOSPC and a failed fsync during commit, merge and GC never lose an acknowledged write and never publish a dangling reference. (c) A GC or merge interrupted by SIGKILL leaves a store that verifies clean. |
| R11-1 | Connection limit | Beyond `--max-connections`, new connections get `503` with `Retry-After` and are counted. Integration test. |
| R11-2 | Accept errors | A connection flood that exhausts the process's file descriptors does not stop the server. Regression test failing on `e8eeafa`. |
| R11-3 | Open-loop overload | Open-loop runs at 100 %, 120 %, 200 % of measured capacity with uncapped client concurrency. Every offered request is accounted for as served, rejected (503), timed out or error, including requests the client could not send. At 200 %: 503s observed, goodput ≥ 90 % of capacity, server-side queueing ≤ the deadline. Recovery to below-capacity latency within 10 s. |
| R11-4 | Bounded intake | Connections, queued requests, request bodies, idle connections and queueing time each have an enforced limit, listed in RESOURCE_MODEL.md with the test for each. |
| R12-1 | Miri | The crossbeam-epoch report is reproduced with the exact dependency version, minimized, and triaged against upstream. No `cfg(miri)` change may alter a production code path without the divergence being listed and justified. |
| R12-2 | TSan | The 8 `oneshot` reports are reproduced with the exact version and minimized. They are classified as false positives only with evidence beyond "TSan does not model fences" (H4), otherwise they stay open. |
| C-REG | Regression tests | Every confirmed defect has a test that fails before its fix and passes after it. |

### Validation campaign

| ID | Experiment | Criterion |
|---|---|---|
| V1 | 24 h sustained mixed read/write with automatic maintenance | 0 acknowledged-write loss, bounded obsolete storage (R9-2), RSS growth ≤ 64 MiB from the 10–20 % window to the last 10 %, 0 unexplained retrieval differences. **If the session cannot host 24 h, the run is reported PARTIAL with its real duration, never as PASS.** |
| V2 | SIGKILL before, during and after publication, including the new reconcile and maintenance points | 0 lost acknowledged writes, deep verify clean before and after GC, index catches up. |
| V3 | Disk pressure: ENOSPC, failed fsync, interrupted GC and merge | R9-4. |
| V4 | Overload | R11-3. |
| V5 | Concurrent retrieval, indexing, maintenance and partition eviction | No error other than 503; hit lists after quiescence equal a fresh rebuild. |
| V6 | Retrieval, citation, compression and ingest regression on the pinned corpora | Hit lists identical to the baseline binary (sha256), citations verify byte-exact, compression ratio and stored bytes identical, ingest time non-inferior (P-NI). |
| V7 | 10M fragments, LongMemEval, competitive engines | Run only where infrastructure permits; otherwise NOT-RUN with the reason. |

### Performance non-inferiority (P-NI), preregistered

- Design: baseline and candidate binaries, **at least 5 alternating repetitions**, each its own
  process execution (the repetition level with the most variance, per Kalibera & Jones).
- Statistic: ratio candidate/baseline of the per-rep medians (latency) or means (throughput).
  95 % CI by bootstrap over reps (10,000 resamples, fixed seed).
- Margin: **non-inferior if the upper CI bound of the latency ratio ≤ 1.10** (lower bound of the
  throughput ratio ≥ 0.90). Applied to: B2 churn p95 (the Phase 1.4 workload), commit latency,
  ingest wall time.
- Any performance claim in PHASE1.5.md cites the command and the raw file.

## 3. Verdicts

Four separate verdicts: **local core stability**, **remote durability**, **portability**,
**production readiness**. Phase 1 gets a core-consolidation **GO** only if every P0 gate and V2,
V3, V4, V5, V6 pass. Unavailable infrastructure stays BLOCKED, unresolved defects stay FAIL,
and the end of a session is not the end of the phase.

## 4. Out of scope

Product features, new query capabilities, distributed services, format changes without a
tested migration, rewrites for aesthetics, native kernels without a profile.

## Amendments

**M1 (2026-12-11, about 15:35 UTC, before any R9-3 mix run).** R9-3 names the P1-C write mix,
which ran for 18 minutes per run in Phase 1.4. Ten such runs (5 ABBA reps × 2 binaries) do not
fit the session alongside the other campaigns, so R9-3 is measured as follows:

- *Primary.* `bench/p15/r9_mix.sh`: each run serves a fresh copy of the same scale store
  (`scale-base`) with the binary's default flags. It drives the server open-loop at a fixed
  600 req/s (about half the P1.4 capacity, so neither binary saturates and both acknowledge the
  same PUT set), with the P1-C mix (refs-only searches, 2 % PUTs, `bench/p14/openloop.py`,
  concurrency 32, seed 500 + rep) for **300 s**. Statistic: server `write_bytes` per acknowledged
  PUT. PUT bodies are deterministic per request index, so the per-PUT ratio equals the
  per-logical-byte ratio. Pass: the candidate/baseline ratio of means is ≤ 0.2, with the upper
  95 % bootstrap bound reported.
- *Secondary, worst case.* `bench/p15/r9_reps.sh` / `r9_sustained.py`: 6,000 sequential 4 KiB
  PUTs on one keep-alive connection into an empty store, so each PUT is its own group commit.
  Reported with the same statistic; not a gate.

A 300 s run offers about 3,600 PUTs (2 % of 180,000 requests), against about 16,700 group commits in the 18-minute P1-C run. Baseline
amplification grows with the number of commits, so the shorter run understates the baseline's
amplification, which biases the comparison against the candidate.

**M2 (2026-12-11, about 15:55 UTC; scope amendment from the project owner, made before any
soak run).** V1 is not executed in this environment, and neither is a shortened substitute.
V1's status is **DEFERRED — EXTERNAL VALIDATION REQUIRED**, never PASS or PARTIAL. The harness
(`bench/p15/soak.py`), its configuration, criteria, resource limits and instructions are kept in
`docs/V1_ENDURANCE_HANDOFF.md` for a run on dedicated infrastructure. V1 was never part of the
core-consolidation GO rule (§3: P0 gates plus V2–V6), so the rule is unchanged. The other
thresholds are unchanged. The final candidate commit and binary hash are frozen after the
outcome-header change (F15-8) is applied, and the gates it affects are re-run on that binary.
