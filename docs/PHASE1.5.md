# NMM — Phase 1.5: Architectural Closure & Operational Resilience

Branch: `claude/zen-einstein-rb9162`. Started from `e8eeafa` = `origin/main` (Phase 1.4 merged as
PR #5). **Not merged.** Plan with frozen gates and amendments M1 and M2:
[PHASE1.5_PLAN.md](PHASE1.5_PLAN.md). Machine-readable verdicts and risk register:
`bench-results/p1.5/acceptance.json` (written by `bench/p15/acceptance.py`). Closure across all
of Phase 1: [PHASE1_CLOSURE.md](PHASE1_CLOSURE.md). Endurance handoff:
[V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md).

Companion documents: [INVARIANTS.md](INVARIANTS.md), [CONCURRENCY.md](CONCURRENCY.md) §7,
[RESOURCE_MODEL.md](RESOURCE_MODEL.md) §6, [FAILURE_MODEL.md](FAILURE_MODEL.md) §5,
[AUDIT.md](AUDIT.md) §Phase 1.5, [FORMAT.md](FORMAT.md), [DEPENDENCIES.md](DEPENDENCIES.md),
[REGRESSIONS.md](REGRESSIONS.md) §Phase 1.5, [ARCHITECTURE.md](ARCHITECTURE.md) §15,
[ENGINEERING.md](ENGINEERING.md) §6, [RUNBOOK.md](RUNBOOK.md), [RESEARCH.md](RESEARCH.md).

Host: 4 vCPU Xeon @ 2.3 GHz (no PMU), 15 GiB, Linux 6.18, ext4 on a virtual disk, rustc 1.99.0
(pinned) plus nightly 2026-12-10 for Miri and the sanitizers. No S3/R2 credentials, no Windows
or macOS host, no physical power cuts.

## 0. Binaries

| binary | sha256 | source | used for |
|---|---|---|---|
| `nmm-base` | `409d14e9…0c25` | `e8eeafa` (Phase 1.4) | baseline in every comparison |
| `nmm-cand` (sigkill) | `97be908c…e80b` | `e7cc51a` | first SIGKILL campaign (`crash/sigkill.json`) |
| `nmm-cand4` | `2343276e…9661` | `4907c42` | timing campaign: R9 sustained, B2, R11, ingest, V5, LongMemEval, R9-3 mix |
| **`nmm-final`** | **`32671442c6a120299b019d981099e02350651453f6eceea445fa1a5e166e7632`** | **`90e446c`** | **final candidate**: workspace tests, overload tests, disk pressure, SIGKILL, R-11 rerun |

`90e446c` differs from `4907c42` only in the outcome-header change (AUDIT F15-8): the response
status and header of 413s, intake 503s, "shutting down" and a dropped writer reply, plus the
tiny_http canned 503's header. No storage, index, maintenance or scheduling code changed, so the
timing results measured on `nmm-cand4` stand for the final candidate; every gate the change
touches (R-11 responses, H-3, disk pressure, crash recovery) was rerun on `nmm-final`.
Commits after `90e446c` change only documentation and evidence.

## 1. Outcome

| | Status |
|---|---|
| P0 gates | 12 PASS (R5-1..3, R9-1, R9-2, R9-4, R11-1, R11-2, R11-4, R12-1, R12-2, C-REG); **2 FAIL (R9-3, R11-3)** |
| Validation | V2, V3 PASS; **V4 FAIL (= R11-3), V5 FAIL**; V6 PARTIAL; V1 DEFERRED — EXTERNAL VALIDATION REQUIRED; V7 NOT-RUN |
| Infrastructure | remote R2/S3 BLOCKED; Windows/macOS NOT-RUN |

**Verdicts** (rule frozen in PHASE1.5_PLAN.md §3; detail in PHASE1_CLOSURE.md):

| Verdict | Status |
|---|---|
| Local core stability | **FAIL**: R9-3, R11-3/V4 and V5 failed their pre-registered criteria; V6 partial |
| Remote durability | **BLOCKED** (no credentials) |
| Portability | **PARTIAL** (Linux only executed) |
| Production readiness | **NO-GO** (V1 deferred, remote blocked, power loss untested, local FAIL) |

What holds: no acknowledged write was lost and no store failed verification in any run: 49
SIGKILL points, 9 disk-pressure runs, 10,000 model seeds twice, concurrent load. Ambiguous commits
are decided in place without a restart. Obsolete storage is bounded by configuration. Overload
yields accounted 503s with `Retry-After`. The descriptor-exhaustion and full-disk outages are
fixed with regression tests.

What fails:
- R9-3: write amplification in the mixed workload is 0.79× the baseline, not ≤ 0.2×; the
  manifests were not the dominant cost there.
- R11-3: the inline merges cause periodic latency spikes, so the recovery criterion fails. The
  same merges double p99 PUT latency on sequential writes — **the observed p99 write-latency
  regression**.
- V5: an incrementally maintained index does not reproduce a fresh rebuild's hit lists. The
  baseline shows the same build dependence.

No threshold was changed after a result.

## 2. What changed (production code)

| Area | Change | Why |
|---|---|---|
| R-5 commit outcomes | Each commit records an operation id in its manifest. An error at or after the publication attempt is decided by re-reading `manifest/<seq>` and, on an object store, re-driving the identical conditional create. `commit` returns `Ok`, `Aborted` or `Indeterminate`; after `Indeterminate` the store refuses new transactions until `reconcile()` decides; `begin()` reconciles first. No reopen needed. | Phase 1.4 required a restart after an ambiguous commit ("manifest 2 already exists"). |
| R-9 merges | Adjacent runs of small segments are merged (tiered, fanout 8, `small_bytes` 8 MiB), keeping the records' original sequence numbers. In `serve` the writer thread merges after every `--merge-every-commits` (default 32) commits and on each maintenance tick. | Manifest bytes per commit grew with the segment count; cumulative writes grew quadratically. |
| R-9 GC | Automatic GC in `serve` with a grace period (default 3 × lease = 1,800 s), keep-manifests, pins, snapshots and in-flight writers protected; `max_deletes` per run and a 200 ms catch-up while work is deferred; a GC boundary marker. The writer lease shortens to grace/3 when the grace is shorter than 1,800 s; a grace below 3 s is refused. | Obsolete manifests and segments were never reclaimed automatically. |
| R-9 disk pressure | 507 below `--min-free-bytes` or above `--max-store-bytes`; ENOSPC during a commit is 507 `aborted`; a merge is skipped when free space is below its input size. | A full disk produced 500s and could stop the writer. |
| R-11 intake | Vendored tiny_http patches 2 and 3: connection cap with a canned 503 + `Retry-After`, accept-error backoff, socket I/O timeouts, a fallible socket split and thread start; bounded request queue and queueing deadline with 503s; every failed write carries `X-NMM-Outcome`. | Phase 1.4 never produced a 503 under overload, and `EMFILE` stopped the accept thread. |
| Logging | `elog!` replaces `eprintln!` in server threads and core diagnostics. | `eprintln!` panics when stderr cannot be written (F15-7). |

No on-disk format change other than the optional operation id in manifests (FORMAT.md; older
binaries ignore it, compat check `bench-results/p1.5/compat/`). No new crates.

## 3. P0 gates

### R-5 — ambiguous commits (R5-1, R5-2, R5-3: PASS)

- `same_store_commits_again_after_an_ambiguous_commit_error` fails on `e8eeafa` ("manifest 2
  already exists", `r5-regression-on-baseline.txt`) and passes after.
- `reconcile.rs` and `s3_emulated.rs` cover every publication boundary on the local backend and
  on the S3 emulator: a lost response, a create that lands after the client gave up, a competing
  writer, and an unreachable store (stays `Indeterminate`; never a blind retry, never a negative
  read taken as final).
- Store model, 10,000 seeds with fault injection and no reopen after a failed commit: 0 failures
  on `e7cc51a` and again on `d4bc066` (`model/gate-*.txt`).

### R-9 — obsolete storage and write amplification

**R9-1 PASS.** The model gained merges, automatic maintenance, pins, snapshots and GC at
grace 0, and GC faults at `store.gc.delete_segment`, `store.gc.delete_manifest` and
`backend.create_if_absent.before_link`: 10,000 seeds, 0 failures, 11,398 merges published,
2,081 fault-stopped GC runs (`model/gate-d4bc066.txt`).

**R9-2 PASS** (`r9/bounded.json`, `bench/p15/r9_bounded.py`). 480 s at 100 PUT/s with
maintenance on (grace 30 s): obsolete bytes peaked at 49.5 MB against the configuration bound of
105.3 MB after equilibrium; growth of the total store tracked live data within 10 %; no upward
trend in obsolete bytes; 48,092 PUTs, 0 errors.

**R9-3 FAIL** (primary statistic per amendment M1, `r9/mix.jsonl`, `bench/p15/r9_mix.sh`).

Five ABBA reps of 300 s at 600 req/s (2 % PUTs, about 3,500–3,700 acknowledged PUTs per run,
the same count for both binaries within a rep), each on a fresh copy of the same scale store:

| | baseline | candidate |
|---|---|---|
| server `write_bytes` per acknowledged PUT, per rep | 236 / 197 / 227 / 236 / 223 KB | 178 / 186 / 173 / 172 / 174 KB |
| ratio of means (candidate / baseline) | | **0.789**, 95 % CI [0.744, 0.865] |
| threshold | | ≤ 0.2 — **not met** |

(`r9/mix.jsonl`, `r9/mix-pni.json`, server metrics and client results in `r9/mix-raw/`.)

Why H2 does not hold here: H2 assumed that manifest bytes dominate the bytes written per commit.
That is true for an empty store written by sequential small PUTs (the secondary measurement
below, ratio 0.106), but not on the scale store under the mixed load. In the candidate's rep 4,
3,325 group commits wrote about 630 MB while live manifests averaged about 15 KB
(`nmm_store_manifest_bytes` 1.89 MB over 127 manifests), so manifests account for roughly
50 MB **[modelled]**. Most of the rest is the per-commit index update, which Phase 1.5 did not
change. Per-file attribution was not measured (no per-file I/O accounting on this host).

*Secondary, worst case* (not a gate; `r9/sustained.jsonl`, 5 ABBA reps, 6,000 sequential 4 KiB
PUTs, one group commit each, `nmm-cand4`):

| statistic | candidate / baseline | 95 % CI |
|---|---|---|
| server `write_bytes` | 0.106 | [0.106, 0.107] |
| final disk footprint | 0.068 | |
| PUT latency p50 (median of reps) | 0.745 | [0.68, 0.85] |
| **PUT latency p99 (median of reps)** | **2.00** | **[1.85, 2.12]** |
| commits/s (mean) | 1.21 | [1.13, 1.28] |

**Observed regression: p99 write latency doubles** (baseline p99 5.8–6.1 ms, candidate
11.3–11.7 ms per rep), while p50, throughput, bytes written and the maximum latency improve. The
cause is the commit-count merge, which runs inline on the writer thread: the PUT that triggers it
waits for the merge. The original thresholds are unchanged and this is reported as a regression,
not waived (risk R-16).

**R9-4 PASS** — see V3 (§4).

### R-11 — overload (R11-1, R11-2, R11-4: PASS; R11-3: FAIL)

- R11-1: `connections_beyond_the_cap_get_503_with_retry_after_and_are_counted` (now also checks
  `X-NMM-Outcome: rejected`).
- R11-2: `descriptor_exhaustion_does_not_stop_the_server` fails on `e8eeafa` (accept error) and,
  at descriptor limits 63 and 64, 4/4 without tiny_http patch 3 (`try_clone().unwrap()` panicked
  the accept thread, F15-6); passes after.
- R11-4: every intake resource has a limit and a test (RESOURCE_MODEL.md §6).
- R11-3 open-loop (`bench/p15/r11_verdict.py`; capacity measured per binary, then 30 s at 100 %,
  120 %, 200 % and 50 %, client concurrency uncapped):

| | baseline (`r11/base`) | candidate `nmm-cand4` (`r11/cand`) | **final `nmm-final` (`r11/final`)** |
|---|---|---|---|
| measured capacity (closed loop, 32 connections, one calibration run) | 1,367.6 req/s | 1,238.7 req/s | 1,224.7 req/s |
| every offered request accounted for (all phases) | yes | yes | yes |
| 100 %: 503s | 38 | 1,613 | 2,766 |
| 200 %: ok / 503 (all with `Retry-After`) | 40,755 / 41,301 | 34,742 / 39,438 | 37,416 / 35,919 |
| 200 %: client connection errors = server sheds | 0 = 0 | 142 = 142 | 147 = 147 |
| 200 %: goodput / capacity (≥ 0.9) | 0.987 | 0.927 | 1.013 |
| 50 % after overload: steady p99 | 19.5 ms | 25.7 ms | 20.5 ms |
| **recovery: seconds after the 10th with p99 > 2 × steady** | **none** | s 19, 21 | **s 11, 16, 19, 21, 23, 26, 29 (up to 100.7 ms)** |
| 50 %: PUT p99 | | 347.7 ms | 320.8 ms |

Accounting, 503 with `Retry-After` and goodput pass on every binary. **R11-3 fails on the
recovery criterion** (written before the run: every second from the 10th on has p99 ≤ 2 × the
phase's steady p99). The slow seconds are not a recovery transient: they recur through the
whole 50 % phase at about one per 2.7 s, and the server performed 12 commit-count merges in that
30 s phase (11 on `nmm-cand4`): 2 % PUTs at about 612 req/s give about 12 commits/s, and a merge
every 32 commits. The baseline, which has no merges, passes. The candidate also sheds earlier: at
100 % of its own measured capacity it returns 1,613–2,766 503s against the baseline's 38, and its
measured capacity is about 10 % lower (single calibration runs, not a P-NI measurement). Both are
attributed to the same inline merges (risk R-16); per-merge timing was not instrumented.

### R-12 — third-party analysis reports (PASS)

- **crossbeam-epoch 0.9.21 (Miri, Stacked Borrows).** Reproduced in 25 lines without NMM; passes
  under Tree Borrows; fixed on upstream `main` (`02fb08a6`), not on `v0.8-next` (0.9.22 in
  preparation). An aliasing-model violation in third-party code, not an NMM defect and not a
  false positive. `cfg(miri)` divergences D1–D3 listed; the `verify_body` divergence removed.
- **oneshot 0.1.13 (TSan).** Seven reports reproduced and minimized. Replacing the fences by
  acquire loads gives 0 reports, and Miri's data-race detector is clean on 32 seeds: classified
  as a fence-modelling false positive with that evidence. Details: CONCURRENCY.md §7.

### C-REG (PASS)

Every confirmed defect has a test that failed before its fix: R-5 reopen, the refresh race,
`EMFILE` at accept, `EMFILE` at the socket split, `eprintln!` on an unwritable stderr
(REGRESSIONS.md §Phase 1.5).

## 4. Validation campaign

| ID | Status | Result |
|---|---|---|
| V1 | **DEFERRED — EXTERNAL VALIDATION REQUIRED** | Not run here and no abbreviated soak was run or counted (amendment M2). Harness, configuration, criteria and limits: [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md). |
| V2 | **PASS** | `sigkill_points.py` on `nmm-final` (`crash/sigkill-final.json`), serve with maintenance every 1 s, GC grace 6 s, checkpoints every 20 updates, 4 writers; SIGKILL at the 1st, 3rd and 40th hit of every instrumented point (commit, reconcile, merge, GC, index). 49 of 57 point/hit pairs reached: 0 lost acknowledged writes, 0 verify errors before and after `gc`, index caught up, 0 missing searches; 17 writes whose response was lost were found durable. Not reached in the 60 s window (reported, not passed): `index.ckpt.create`@40, `before_sync`@3/40, `before_rename`@1/40, `after_rename`@1/3/40. Earlier run on `e7cc51a`: 44 of 51, same invariants (`crash/sigkill.json`). SIGKILL does not test power loss. |
| V3 | **PASS** | = R9-4. On `nmm-final` (`disk-final/`): real ENOSPC on a 40 MiB tmpfs (326 × 200, 1,174 × 507 `aborted`) and 8 injected EIO/ENOSPC faults at commit fsync, directory fsync, segment upload, post-publication, merge upload, merge publication, GC segment and GC manifest delete. 9/9: every fault fired, 0 lost acknowledged writes, 0 partial objects, 0 failures without an explicit outcome, writes recover (40/40), deep verify clean before and after `gc`. Table: FAILURE_MODEL.md §5. |
| V4 | = R11-3 | see §3 |
| V5 | **FAIL** | see below |
| V6 | **PARTIAL** | see below |
| V7 | NOT-RUN | 10M fragments and competitive engines not run (host and session time). LongMemEval ran as part of V6. |

### V5 — concurrent retrieval, indexing, maintenance and eviction (FAIL)

`bench/p15/v5_concurrent.py` on `nmm-cand4`, `v5/v5.json`: 4 writers and 4 searchers for 120 s
with `NMM_INDEX_CACHE_NS=2`, merges every 8 commits, GC every second (grace 6 s), checkpoints
every 20 updates.

- 14,563 PUTs and 93,813 searches, all 200; 0 exceptions, 0 wrong texts; 82,277 citations
  checked byte-exact by range GET; every acknowledged token found by search; the index caught
  up; 0 maintenance errors (928 merges, 7,827 manifests and 7,277 segments collected); deep
  verify clean.
- **Criterion failed:** after quiescence, 71 of 280 queries returned a hit list that differs
  from the same store with a freshly rebuilt index. In the three recorded examples the top three
  hits are identical; the differences are lower in the list.

Cause, partly established: the index's output depends on how it was built, independently of the
Phase 1.5 changes. Invariant I-R1 guarantees the same hit list for the same index *generation*
only. Evidence: three fresh LongMemEval builds by the *baseline* binary from identical input give
different `mean_tokens_delivered` in the context-budget results (for example 8,165.198 vs
8,165.123 at 8,192 tokens) and index sizes of 173.4, 153.6 and 152.9 MB
(`v6/lme-base-repeat.txt`). Not established: which mechanism (tie order across tantivy
segments, or BM25 statistics that still count superseded documents) produces the 71 differences.
The harness passes flags that the baseline lacks, so V5 itself could not run on the baseline.
**V5 stays FAIL** against its pre-registered criterion; the property is recorded as risk R-20.

### V6 — regression on the pinned corpora (PARTIAL)

| part | result |
|---|---|
| hit lists vs baseline (B2 churn workload, 8 namespaces × 150 queries) | **identical on the same store**: the baseline binary on a copy of the candidate's store gives the candidate's hash `e1503f9f…`, and the candidate on the baseline's store gives `3a8d5a7a…` (`b2/*-on-*store.json`). The B2 runs themselves differ (`3a8d5a…` vs `e1503f…`, each constant over 5 reps) because the two stores were built separately (see V5). |
| B2 latency (P-NI, 5 ABBA reps) | p95 ratio 0.983 [0.953, 1.077] PASS; p50 1.015; p99 1.047 [0.969, 1.100]. Peak RSS 216–225 MiB both. |
| citations | byte-exact: LongMemEval 2,914/2,914 both binaries; V5 82,277/82,277 |
| LongMemEval recall | identical to the baseline in every recall field (one run each; `v6/lme-*.json`) |
| ingest time (P-NI, 5 ABBA reps, `v6/ingest-pni.jsonl`) | total wall 1.054 [0.936, 1.054] PASS; index build 0.993 [0.959, 1.079]. Secondary: the `source` put phase (under 1 s) 1.049 [0.829, 1.196] exceeds 1.10 at its upper bound. |
| stored bytes | **not identical, as the criterion requires.** Segment bytes: candidate 794,315,895–794,318,007, baseline 794,316,426–794,318,678; the baseline itself varies by 2.2 KB between runs, so byte identity is not reproducible on either binary. Manifests: +41 B each (3,123 vs 3,000–3,003 B for 3 manifests), the operation id documented in FORMAT.md. |

V6 is PARTIAL rather than PASS because its "stored bytes identical" clause is not met as written,
even though the cause (run-to-run variation present in the baseline, plus the documented
operation id) is established.

LongMemEval single-run timings (not a P-NI measurement): index build 16.1 s vs 11.2 s,
`nmm_fragments` search p50 1.20 vs 1.00 ms. The 5-rep ingest comparison shows no index-build
difference (0.993), so these are recorded as single observations only.

## 5. Outstanding risk register

| ID | Risk | Likelihood | Impact | Mitigation / next step |
|---|---|---|---|---|
| R-15 | crossbeam-epoch 0.9.21 Stacked Borrows violation (fixed on `main` only) and unreleased ordering fixes #1355/#1363 | low | medium | update to 0.9.22 when released; rerun `bench/p15/r12/run.sh` |
| R-16 | inline merges on the writer thread: p99 PUT latency ×2.0 on sequential small PUTs; periodic search and PUT latency spikes under open-loop load, one per commit-count merge (R11-3) | high | medium | tune `--merge-every-commits` / `--merge-max-input-bytes`; moving merges off the writer thread needs a new ordering argument (Phase 2) |
| R-17 | obsolete storage is bounded by grace × write rate, not by a fixed size | medium | low | `--max-store-bytes`; a shorter `--gc-grace-secs` (the lease adapts) |
| R-18 | remote durability unvalidated (no R2/S3 run) | high | high | `s3_real` with `NMM_S3_REAL_TESTS=1` on a dedicated bucket |
| R-19 | power-loss durability untested (SIGKILL and simulated loss only) | medium | high | physical power-cut testing on target hardware |
| R-20 | hit lists depend on how the index was built (incremental vs rebuild, separate builds); I-R1 holds per generation only | high | medium | decide whether cross-build determinism is a product requirement; if so, define tie-breaking and statistics independent of segment layout |
| R-21 | after merges, `nmm verify` reports "checkpoint ignored … not a prefix of the manifest" and falls back to scanning footers | medium | low | observed in the disk-pressure runs; correctness unaffected (verify clean), cost is a slower open; not investigated |
| R-22 | V1 (24 h endurance) not run | — | high | external run per V1_ENDURANCE_HANDOFF.md |
| R-P1 | a search on a namespace with no visible fragment widens to exhaustion (from Phase 1.4) | medium | low | open |

## 6. Evidence

All raw results are in `bench-results/p1.5/` (about 1.1 MB). Text outputs larger than 64 KB are
gzip-compressed (`r12/oneshot-tsan-0.1.13.txt.gz`); the rest are small JSON/text files kept
uncompressed so they diff in review. The acceptance matrix is
`bench-results/p1.5/acceptance.json`. Binary hashes: `campaign-binaries.sha256`,
`r11/*/binary.sha256`, and `bin_sha256` in every JSON line.

## 7. Reproduce

```sh
cargo build --release                                   # nmm-final = target/release/nmm at 90e446c
cargo test --workspace --release                        # workspace-tests-final-candidate.txt
cargo test --release -p nmm-cli --test overload         # R-11, R-9 server, F15-6..F15-8
cargo test --release -p nmm-core --test model           # set NMM_MODEL_SEEDS=10000 for the gate
bench/p15/campaign.sh BASE_BIN CAND_BIN WORKDIR [steps] # r9sustained r9bounded b2 r11 ingest v5 lme r9mix
python3 -I bench/p15/disk_pressure.py BIN STORE ATTEMPTS SIZE [--fault SPEC]
python3 -I bench/p15/sigkill_points.py --bin BIN --out OUT.json
python3 -I bench/p15/r11_verdict.py bench-results/p1.5/r11/<run>
python3 -I bench/p15/pni.py FILE.jsonl PATH --stat median --margin-upper 1.10
python3 -I bench/p15/acceptance.py                      # writes bench-results/p1.5/acceptance.json
```
