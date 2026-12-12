# NMM Phase 1.6 — Deterministic Core & Bounded Maintenance

Plan, hypotheses, gates and amendments: [PHASE1.6_PLAN.md](PHASE1.6_PLAN.md) (frozen at
`e913de2` before any code change; amendments A1–A3 written before the arm each one changes).
Architecture: [ARCHITECTURE.md §16](ARCHITECTURE.md). Invariants: I-R1 (amended), S-M3, S-M4,
S-K1, S-C2 (amended) in [INVARIANTS.md](INVARIANTS.md). Machine-readable verdicts:
`bench-results/p1.6/acceptance.json`.

## 0. Provenance

| Item | Value |
|---|---|
| Phase 1.5 frozen candidate `90e446c` | not reachable after the Phase 1.5 squash; `7652be7` built at `/home/user/nmm` reproduces `nmm-final` `32671442…7632` bit for bit, so its tree is the frozen candidate |
| Phase 1.5 closure evidence `c111cac` | unreachable; its content is the `7652be7` tree (`bench-results/p1.5/`) |
| Baseline | Phase 1.4 `e8eeafa` built at `/home/user/nmm-base`: **`nmm-base16` = `f5ef4b1f…45ae`**. The Phase 1.5 baseline hash `409d14e9…` did not reproduce (release builds embed paths); the baseline is re-measured in every paired campaign |
| Datasets | 8/8 `manifest_sha256` equal to Phase 1.5 (`bench-results/p1.6/datasets-verify.txt`) |
| Measured candidate | `dea6414`, `nmm-cand` sha256 `dd36aa8b66bb3d30d6581a167083e34a2b2c9547f0668674588bee178bb99c6e`: every performance gate, R11-3, V5, V6, LongMemEval, the 10,000-seed model and SIGKILL ran on this binary |
| **Final candidate** | **`87ecf72`**, `nmm-cand2` sha256 **`ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac`** (built at `/home/user/nmm`, `cargo build --release`, toolchain 1.99.0). It differs from `dea6414` only in `serve::run`: when `min(segment target, --merge-max-input-bytes)` < 2 × `small_bytes` (8 MiB), `small_bytes` is lowered to bound/2 instead of refusing to start. With default options (merge budget 1 GiB) that branch is not taken, so the measured gates carry over. The defect was found by the disk-pressure campaign, whose harness uses a 2 MiB budget. The gates that reach the change were rerun on `87ecf72` (protocol §5.4): disk pressure, overload tests, workspace tests (110/110, `workspace-tests-cand2-names.txt`) and R9-2. Later commits on the branch change only `docs/`, `bench/` and `bench-results/`; `git diff 87ecf72 -- crates` is empty |

## 1. Diagnostics (Workstream A), measured

All diagnostics: one 120 s run of the M1 primary workload (`bench/p16/mix_run.py`: the
`r9_mix.sh` window, P1-C mix, 600 req/s, 2 % PUTs, seed 500) on a fresh copy of `scale-base`.
Single runs; they select arms, they do not decide gates. Files in `bench-results/p1.6/diag/`.

### 1.1 Where the write bytes go (a1, Phase 1.5 behaviour plus counters)

`nmm-inst` (= Phase 1.5 + counters): 161,250 write_bytes per PUT (baseline 133,091). Attributed
104,073 B/PUT:

| category | B/PUT | share of attributed |
|---|---:|---:|
| catalog checkpoints (4 × ≈30 MB, every 256 commits) | 80,495 | 77.3 % |
| Tantivy commits (mostly `meta.json`/`.managed.json`) | 8,378 | 8.1 % |
| Tantivy merges | 7,289 | 7.0 % |
| manifests | 7,279 | 7.0 % |
| segments, index meta, side log, merges | 632 | 0.6 % |

The unattributed ≈57 KB/PUT is page-granular accounting of small files plus the filesystem
metadata blocks their creation, rename and deletion dirty (§1.4). **HA1 supported**
(checkpoints + Tantivy ≥ 60 %, manifests ≤ 15 %). The Phase 1.5 belief that index work
dominates is **refuted**.

### 1.2 Why the writer paused (a1)

Writer maintenance: 11.81 s over 47 runs, max 313 ms. Of that, `merge_install` 11.69 s
(full catalog rebuild `refresh_build` 10.0 s, checkpoint load 1.22 s, footer reads 0.47 s);
merge preparation 0.067 s; publication 0.032 s. PUT p99 300.6 ms, write-queue wait max 312 ms.
**HB1 confirmed** (post-publication reload 85 % ≥ 50 %).

### 1.3 V5 cause (d1, Phase 1.5 binary `nmm-final`)

`bench/p16/v5_diag.py` (the V5 load verbatim, then two independent fresh rebuilds, full
responses with unrounded scores, fragment ids and per-partition BM25 statistics):
73/280 lists differ; **every** difference is a tie at an identical f32 score (live vs rebuild 70,
rebuild vs rebuild 71). Zero population, statistics, visibility, score or truncation
differences. **HD1 supported.** HD2 (ULP drift across layouts) was not observed in V5, but the
determinism test found a 1-ULP difference between Block-Max WAND and the exhaustive scorer on a
3-term query; the collector therefore rescores (ARCHITECTURE §16.7). Custom BM25 statistics were
not written: the defaults do not cause the mismatch.

Canonical collector, same diagnostic (d2): **0/280** live vs rebuild and rebuild vs rebuild.

### 1.4 Syscall attribution (after C4 and C2)

`bench/p16/strace_attrib.py` (60 s, 711 PUTs, `diag/strace-c2.json`): syscall payload ≈10 KB/PUT,
touched file pages ≈29 KB/PUT, `write_bytes` ≈48 KB/PUT. The remainder follows the number of
files created and removed per commit (staging → rename, manifest tmp → link → unlink, Tantivy
segment files, GC unlinks), not the bytes. This motivated amendment A3 (C1).

## 2. Arms (Workstreams B and C), screened

| arm | change | write B/PUT | writer pause max | PUT p99 | freshness p99 | decision |
|---|---|---:|---:|---:|---:|---|
| a1 base | `nmm-base16` | 133,091 | — | 13.8 ms | — | reference |
| a1 inst | Phase 1.5 + counters | 161,250 | 313 ms | 300.6 ms | 0.30 s | reference |
| B | split-phase merge, slot-table install | 171,936 | **3.7 ms** | 11.5 ms | 0.30 s | **accepted** (84× shorter pauses; HB2 confirmed) |
| C4 | checkpoint by uncovered segments | 79,696 / 91,791 (2 runs) | 2.7 ms | 251 / 16.6 ms | 0.30 s | **accepted** (−47 to −54 %) |
| C2 | 1 s index batching | 47,813 | 3.9 ms | 9.4 ms | 1.10 s | **accepted** (−40 %) |
| C1 | update-sized index writers | 30,598 | 4.6 ms | 8.1 ms | 1.10 s | **accepted** (−36 %) |
| C3 | Tantivy merge-policy tuning | not screened | | | | **rejected a priori**: all Tantivy merge output is ≈0.7 KB/PUT after C1, below the 10 % screening threshold |

The C4 run-1 PUT tail (p99 251 ms, max 685 ms) coincided with a host-wide stall (load generator
send lag 368 ms, search p99.9 347 ms, one 274 ms commit fsync) while the writer's maintenance
maximum was 2.7 ms; run 2 shows p99 16.6 ms. Single runs on this host have that much tail noise,
which is why the gates use paired repetitions.

## 3. Acceptance

Machine-readable matrix: `bench-results/p1.6/acceptance.json` (generator
`bench/p16/acceptance.py`). Every acceptance measurement ran once on the frozen candidate. No
threshold was changed after a result was seen. CPU-heavy correctness campaigns did not run
concurrently with performance runs.

### 3.1 Historical gates (verdict rule of PHASE1.5_PLAN.md §3, unchanged)

| Gate | Status | Result |
|---|---|---|
| R5-1, R5-2 | PASS | reconcile and outcome tests pass in the workspace suite on `87ecf72` |
| R5-3, R9-1 | PASS | 10,000-seed store model, 0 failures (2,724 s). It published 6,289 merges, of which 3,851 were split-phase groups published after concurrent commits, and dropped 947 stale groups. 2,105 GC runs were stopped by injected faults (`model-10000.txt`) |
| R9-2 | PASS | rerun on `87ecf72` (`r9/bounded-cand2.json`): 480 s at 100 PUT/s, 4 KiB PUTs, grace 30 s. After equilibrium, obsolete bytes peaked at 48.1 MB against a configuration bound of 104.3 MB. Growth is attributable to live data, and there is no upward trend. 48,069 PUTs, 0 errors. Phase 1.5: 49.5 MB vs 105.3 MB |
| **R9-3** | **PASS** | M1 mix, 5 ABBA reps. Write bytes per acknowledged PUT: ratio of means **0.1492 [0.1402, 0.1570]** (threshold ≤ 0.20). Candidate 31.3–38.2 KB per PUT, baseline 220–236 KB. Drained validity check: 0.1493 [0.1402, 0.1571], PASS. Phase 1.5 measured 0.789 |
| R9-4 = V3 | PASS | rerun on `87ecf72`, 9/9 runs. Real ENOSPC on a 40 MiB tmpfs: 436 PUTs acknowledged, 1,104 refused and absent from the store. Plus 8 injected EIO/ENOSPC faults. 0 lost, 0 partial, 0 unexplained, verify clean before and after gc, recovery 40/40 |
| R11-1, R11-2 | PASS | overload tests 10/10 on `87ecf72` (9/9 on `dea6414`) |
| **R11-3 = V4** | **PASS** | capacity 1,703.4 req/s, every offered request accounted for. At 200 % load: 49,734 × 503, all with `Retry-After`. Recovery criterion met: steady-state search p99 15.23 ms, no late seconds. Baseline on the same host: capacity 1,555.5 req/s, PASS. Phase 1.5 FAILed this gate |
| R11-4 | PASS | RESOURCE_MODEL.md rows for every new resource |
| R12-1, R12-2 | PASS | dependencies unchanged since `7652be7` (Cargo.lock identical), so the Phase 1.5 analysis stands |
| C-REG | PASS | every defect confirmed in this phase has a test that fails before the fix and passes after (REGRESSIONS.md §Phase 1.6) |
| V1 | DEFERRED — EXTERNAL VALIDATION REQUIRED | not run, no substitute ([EXTERNAL_VALIDATION_HANDOFF.md](EXTERNAL_VALIDATION_HANDOFF.md)) |
| V2 | PASS | SIGKILL at 57 instrumented point/hit pairs, of which 53 were reached. The 4 unreached pairs are `index.ckpt.*` at hit 40, and they are not claimed. 0 lost acknowledged writes, 0 verify errors, 0 missing searches; 28 ambiguous writes were found durable (`crash/sigkill.json`) |
| **V5** | **PASS** | 120 s with 4 writers, 4 searchers, 2,425 merges, GC and checkpoints. **0/280** hit lists differ from a fresh rebuild; 80,161 citations byte-exact; 0 of 200 acknowledged tokens missing; verify OK. Phase 1.5 measured 71/280 |
| **V6** | **FAIL** | the criterion is reported as historically written. Hit lists differ from the baseline binary on the same store: 576/1,200 lists on the base store and 561/1,200 on the candidate store, all reorderings among equal scores. Stored bytes are not identical: segment bytes are within the baseline's own run-to-run spread, and manifests are +41 B each for the operation id. Passing clauses: citations byte-exact (2,914/2,914), compression 6.19× identical, LongMemEval recall identical, ingest P-NI 1.0475 [0.9225, 1.0608] |
| V7 | NOT-RUN | host and session time |

### 3.2 Pinned regressions

| Gate | Status | Result |
|---|---|---|
| **B2** (churn retrieval P-NI, margin 1.10) | **FAIL** | p95 ratio of medians **0.9734 [0.8373, 1.3652]**: the upper bound exceeds 1.10. p50 1.0117 [0.8953, 1.1976]; p99 0.9183 [0.8269, 1.3398]. The point estimates favour the candidate. The interval's width comes from candidate rep 1 (p95 13.3 ms against 8.7–10.0 ms in reps 2–5; baseline 9.7–10.6 ms). One hypothesis is the cold page cache of the freshly built store, but it was not tested. The gate was not rerun, as protocol §5.4 requires. Candidate hit lists are identical in every rep (sha256 `fa553deb…`) |
| Ingest | PASS | wall-time P-NI 1.0475 [0.9225, 1.0608]; compression identical |
| LongMemEval | PASS | every recall and evidence-coverage field equals the baseline; citations 2,914/2,914. The only difference is mean tokens delivered at the 8,192-token budget (8,165.20 vs 8,165.15), from tie order at the budget edge |

### 3.3 Proposed gates (preregistered in PHASE1.6_PLAN.md §4.2/§4.3; owner approval pending; not part of the verdict rule)

| Gate | Status | Result |
|---|---|---|
| G-WP99 | PASS | sequential 4 KiB PUT p99: ratio 0.7436 [0.6426, 1.0169] (Phase 1.5: ×2.00) |
| G-FRESH | PASS | all 5 candidate reps under the M1 mix: freshness p99 ≤ 1.101 s, max 1.131 s (thresholds 3 s and 10 s) |
| G-MAINT | PASS | longest interval with eligible merge work and no publish: 3.5 s (threshold 60 s). After the drain: index lag 0, GC deferred 0, merge debt 0 in every run |
| V6′ | PASS | (i) candidate hit lists equal the exhaustive reference collector on 1,200/1,200 queries on both stores, and are identical across two independent builds. Every difference from the baseline is an equal-score reordering; the baseline's own two builds differ in 455 lists. (ii) Stored bytes are within ±0.1 % of the baseline: segment bytes within 0.0003 %, LongMemEval store +1,875 B |


## 4. Negative results and rejected approaches

- **Phase 1.5 belief "index commits dominate write amplification"** — refuted by a1 (catalog
  checkpoints 77 %).
- **C3 merge-policy tuning** — rejected without a screen (bound above).
- **Persistent index writers (preregistered C1)** — not screened (A3): writer persistence
  changes neither the number of commits nor segments per commit, so it cannot move write bytes.
- **Rebuilding the catalog after a merge off the writer thread** (an alternative to the slot
  table) — not pursued: the slot table removes the rebuild instead of moving it, and keeps
  S-C1's single install point.
- **Counting merge reservations against `--max-store-bytes`** — tried during B and reverted:
  it turned every in-flight merge into transient 507s near the budget
  (`writes_refused_for_space_are_accepted_again_once_maintenance_reclaims_it` failed 2/3).
  Reservations protect physical free space only.

## 5. Changes to tests

- `overload.rs::an_unwritable_log_does_not_stop_the_writer` now forces the merge error with
  `NMM_FAULT=store.merge.before_upload@n=err`. The Phase 1.5 version used an input limit no
  filesystem could satisfy; the planner-sized reservation no longer refuses it. The test also
  waits for the maintenance thread's error and checks a PUT afterwards.
- `model.rs` merge options are drawn from valid options only (invalid ones are refused by
  `plan_merge`, covered by unit tests), and a split-phase case was added.

## 6. Reproduction

```
cargo build --release                                     # final candidate (87ecf72); dea6414 for the measured gates
bench/p16/r9_abba.sh BASE CAND /home/user/stores/scale-base WORK bench-results/p1.6/accept/r9-3.jsonl 5 300
python3 bench/p15/pni.py bench-results/p1.6/accept/r9-3.jsonl write_bytes_per_put --stat mean
bench/p16/campaign.sh BASE CAND WORK [build gwp99 b2 v6 r11 ingest v5 lme model sigkill disk overload]
python3 bench/p16/mix_run.py --bin BIN --src STORE --work W --label L --rep 0 --dur 120   # diagnostics
python3 bench/p16/v5_diag.py BIN WORK 120 4 4                                           # V5 diagnosis
cargo test --workspace --release
python3 bench/p16/acceptance.py                           # writes bench-results/p1.6/acceptance.json
```

## 7. Verdicts

| Verdict | Status | Basis |
|---|---|---|
| **Local core stability** | **FAIL** | The three Phase 1.5 blockers now pass: R9-3 (0.149), R11-3/V4 and V5 (0/280). All integrity and crash gates are preserved. **V6 as historically written FAILs**, because the tie order changed by design. The pinned **B2** regression also FAILs at its upper confidence bound. Under the frozen rule (every P0 gate and V2–V6), the verdict is FAIL. The proposed V6′ passes and is reported separately; it does not replace V6 |
| Remote durability | BLOCKED | no authorized R2/S3 bucket |
| Portability | PARTIAL | Linux only; no platform code changed |
| **Production readiness** | **NO-GO** | V1 deferred, remote durability blocked, power loss untested, local core stability not GO |

What would change the local verdict needs owner decisions. These are listed in
EXTERNAL_VALIDATION_HANDOFF.md §5:

- approving V6′ as the successor criterion;
- deciding whether a B2 rerun with a warm-up rep is admissible.

Phase 1.6 does not make either decision itself.
