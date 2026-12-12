# NMM — History Tracker

## Rule: what this file is (and is not)

**History Tracker ≠ Changelog.**

| | Changelog | History Tracker (this file) |
| --- | --- | --- |
| Question it answers | *What* changed in the product, per release? | *How and why* did we get here: what did we believe, test, get wrong, and learn? |
| Audience | users of a release | future engineers and researchers continuing the work |
| Unit | a shipped change | an investigation event: question, hypothesis, evidence, decision, error, dead end, limitation |
| Includes failures? | rarely | **always**: mistakes, wrong numbers, rejected ideas and open problems are the most valuable entries |
| Ordering | by version | newest session first, oldest at the bottom |

### Rules for writing entries

1. **Newest session first.** Users and agents should read from the top and insert each new
   session directly below these rules. Keep the oldest sessions at the bottom and preserve
   the event order within each session. If a past entry needs a correction, add a new entry
   that references the original by ID (e.g. "supersedes S1-E07").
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

## Session 12 — 2026-12-12 — Storage follow-up to closure

- **Branch** main. **Start** 2fe4771. **Goal** identify lower-cost writes with identical semantics.
- **S12-E01 · RESEARCH [read]** [Review §5](CORE_PERFORMANCE_REVIEW.md#5-storage-follow-up-on-2026-12-12) traces the 16 MiB transaction window, pinned FastCDC minimum and manifest copy. The [closure report](PHASE1_CLOSURE_REPORT.md) still leaves A4 open.
- **S12-E02 · RESULT [measured]** [Archived A4 rows](../bench-results/phase1-closure/perf/gwp99-guard15.jsonl) show zero checkpoint counts across both arms. Local store and filtered library tests passed 20 and 10 respectively. Commands in §5.
- **S12-E03 · EXPERIMENT [modelled]** [Planner replay](../bench/closure/merge_model.rs) at cadence 128 vs 32 adds 272,355 manifest references for 19,922,944 fewer rewrite bytes. Avoid tuning cadence from merge bytes alone.
- **Handoff** No runtime edits. Attribute A4 first. Independently test borrowed small PUTs and single-buffer encoding against byte and fault oracles. RSS and latency effects remain unmeasured. External gates remain open.

---

## Session 11 — 2026-12-12 — Core speed and accuracy review

- **Branch** main. **Start** 2fe4771. **Goal** assess closure and identify safe speed and memory experiments.
- **S11-E01 · RESEARCH [read]** [Closure report](PHASE1_CLOSURE_REPORT.md) confirms D1–D3 fixes. A4 still blocks readiness. The [review](CORE_PERFORMANCE_REVIEW.md) splits archived pairs by order without regrading them.
- **S11-E02 · RESULT [measured]** The [probe](../bench/closure/tie_probe.rs) at 40,000 ties visited 799,963,720 entries in retain versus 115,234 with adaptive spacing. Conditions and timings are in the review. Full-query impact remains unknown.
- **S11-E03 · DECISION [untested]** Prefer testing delayed compaction and bounded exhaustive fallback. Cutting boundary ties risks changing canonical results. Keep relevance experiments opt-in.
- **Handoff** Documentation and standalone diagnostic only. Start with A/A attribution on the closure host class. Measure tie prevalence before changing rank::top. B2 and other external checks remain open.

---

## Session 10 — 2026-12-12 — Phase 1 closure: final local hardening and verification

- **Branch:** `claude/gallant-mendel-mw99ku`, PR #8. **Start:** `07b6cc9`, which reproduces
  `87ecf72` bit for bit.
- **Goal:** the owner's brief "Phase 1 Closure — Final Local Hardening & Verification": find and
  fix demonstrated defects, strengthen failure coverage, run a real-data campaign and a
  stability run, and give five separate verdicts. The owner later made the reproduced
  acknowledged-write loss a P0 release blocker with an explicit isolation directive.
- **Records:**
  - [PHASE1_CLOSURE_PLAN.md](PHASE1_CLOSURE_PLAN.md) (frozen; amendments A1–A4);
  - [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md);
  - [PHASE1_CLOSURE_REPORT.md](PHASE1_CLOSURE_REPORT.md);
  - [PHASE1_CLOSURE.md](PHASE1_CLOSURE.md) §0;
  - ARCHITECTURE.md §17; INVARIANTS.md (S-T1, S-B2, H-4, H-5);
  - `bench-results/phase1-closure/acceptance.json`.
- **Final candidate:** `crates/` of `e588f57`, sha256 `1f0da366…0428`.

### Timeline of events

**S10-E01 · DECISION.** The plan was frozen before any production change. ADR-0002 reopens code
changes for demonstrated defects only; every ADR-0001 decision stands.

**S10-E02 · ERROR (pre-existing, P0) [measured].** D1: `serve` stages a whole batch in one
transaction. A PUT failing after staging left `pending` chunks, a half frame or a lost sealed
segment behind; later PUTs deduplicated against them and were acknowledged with dangling
references.

- Detection: a new store test failed on `07b6cc9` with `content hash mismatch` after an
  acknowledged commit.
- Measured on the old tree: the damage spreads to later transactions, in-process deep verify
  reports 0 errors, and the store no longer opens (`d1/legacy-effects.txt`).
- Over HTTP, an acknowledged 70 MiB PUT reads back 500 (`d1/creg-write_path-on-07b6cc9.txt`).
- Why it escaped: no campaign sealed a segment mid-batch, and the model never failed one operation
  of several in a transaction.

**S10-E03 · FIX.** Poisoned transactions plus `Store::commit_group`. The failed operation is
excluded, the rest are restaged in a fresh transaction, and nothing is cloned (invariant S-T1,
ARCHITECTURE.md §17.1). Tests:

- the store enumeration of every staging-fault position;
- a permanent group-commit step in the model;
- an HTTP test with restart.

Mutation check: with poisoning disabled, the store test and the model fail.

**S10-E04 · RESULT [measured].** Detection in existing stores (A1). `nmm verify` falls back to a
read-only reference scan and lists every affected version (2/2 on the damaged store, exit 2).
Deep verify cross-checks catalog locations against footers (S-B2), with 0 false positives on
three healthy 12.97 GiB scale stores. No salvage tool exists (open).

**S10-E05 · ERROR + FIX (pre-existing).** D2: `Range: bytes=-N` returned the first N+1 bytes;
unsatisfiable ranges returned 206; there was no `Content-Range`. Now RFC 9110 single-range.
D3: timed-out writes stayed queued without bound; now at most `--threads` queued, then 503.
Both have tests that fail on `07b6cc9`.

**S10-E06 · RESULT [measured].** Performance on the final binary:

- official G-WP99 vs `nmm-base16` (rebuilt bit for bit): 0.898 [0.794, 0.994], PASS;
- group commit vs `87ecf72`: PUT/s 1.053 [1.015, 1.114], p99 1.034 [0.889, 1.078];
- ingest 1.046 [0.964, 1.057]; stored bytes +0.00003 %; compression 6.20× identical;
- R9-3 0.148 [0.142, 0.155].

**S10-E07 · ERROR (plan) → DECISION.** The plan §3 guard (G-WP99 workload vs `87ecf72`, 5 reps)
gave 0.933 [0.763, 1.113]: not passed, because the CI is too wide. It was not rerun selectively.
A4 was written first and extends it to 15 reps, with the verdict computed on all of them
(two-stage, decided after stage 1, as the report states).

**S10-E07b · RESULT [measured] → OPEN.** The A4 guard over 15 reps gave p99 1.060
[0.923, 1.113]: **FAIL**. Also p50 1.026 and commits/s 0.975, with bytes written unchanged.

- Code reading finds no mechanism: the same store calls per request, plus small vectors, two
  atomics and an inert fault check.
- Code layout and host drift are untested hypotheses (`perf/gwp99-guard15-analysis.md`).
- Local engineering closure is INCOMPLETE; Phase 2 readiness is NO-GO until this is attributed
  (risk R-29).

**S10-E08 · RESULT [measured].** Failure coverage on the final binary:

- standard SIGKILL: 53/57 reached, 0 lost acknowledged writes;
- closure SIGKILL: 39/39 kill phases, including the four `index.ckpt.*@40` cases (via
  `NMM_INDEX_CKPT_TAIL`), 12 kills during recovery and 9 compound fault-then-kill runs; 0 lost;
- disk pressure: 9/9;
- workspace: 117 passed, 0 failed.

**S10-E09 · RESULT [measured].** Scale-store campaign. The three scale stores were rebuilt from
corpora that match their pins, except `source` (S10-E12).

- V6′: one capture hash across candidate, `87ecf72` and the reference collector on both stores;
- LongMemEval: recall and coverage identical; 2,914/2,914 citations exact;
- V5: 0/280;
- R11-3 PASS; G-FRESH p99 1.101 s / max 1.402 s; G-MAINT 3.1 s; R9-2 PASS.

**S10-E10 · RESULT [measured].** 20-minute stability run:

- 42,093/42,093 acknowledged versions byte-exact;
- 1,725,683 citations exact;
- rebuilt = stressed = reference (`53f5ca80…`); verify clean.

Trend: the raw half maxima are confounded by the burst. A window rule defined after seeing the
data shows no upward trend. RSS was still rising at 1.7 MiB/min at the end (new risk R-27; V1
must show a plateau).

**S10-E11 · HYPOTHESIS → RESULT [measured].** R-23, no B2 rerun:

- maintenance on the first serve does nothing (refuted as a cause);
- across 2 fresh builds, the tail appears only on a first run that reads from storage
  (824 MB, p95 12.4 ms vs 6.5–6.9 ms); build 2 showed no tail.

The page-cache-miss mechanism is supported but not established for the historical run. B2 stays
FAIL locally and EXTERNAL VALIDATION REQUIRED. The external protocol now has to declare a warm-up
or cold condition and a `REFERENCE` mode (M1).

**S10-E12 · LIMITATION.** The pinned `source` corpus (`7b7eafb2…`) cannot be rebuilt with
cargo 1.99: vendoring the `4355268` lockfile gives 17,459 files, against 17,579 pinned. The current
tree (`24bffcf6…`) is used for both arms of every comparison (A3, R-28).

### Rejected

- **Per-operation savepoints**, because a lost sealed segment also holds earlier operations' frames.
- **Poisoning and failing the whole batch**, because one bad request would fail up to 4,096
  others.
- **Whole-transaction cloning**: replaying inputs costs nothing on the success path, as measured.
- **Rerunning the 5-rep guard until it passes**: replaced by a preregistered 15-rep extension.
- **Treating the raw half-maxima rise as a leak**: both peaks are inside the burst.

### Handoff

Final:

- 10,000-seed model: **pass** (48,012 group commits, 17,095 isolated failures);
- A4 guard: **FAIL**;
- `acceptance.json` verdicts: local engineering closure **INCOMPLETE**; local core acceptance
  **NOT GO — pending B2** (every required gate passes); Phase 2 **NO-GO**; Research Preview
  **NOT READY**; production **NO-GO**.

**Next session, first:** attribute R-29. Run an A/A of `87ecf72` against itself (layout and
host variance) and `perf record` on both binaries under the G-WP99 workload. If the cost is real,
find and remove it, then rerun the guard with a fresh preregistration.

External items, each with a procedure in EXTERNAL_VALIDATION_HANDOFF.md, which now includes a
minimal macOS and R2 runbook in §0. Any external run must use the closure binary, not
`87ecf72`:

- B2, with a declared warm or cold protocol;
- V1;
- real R2/S3;
- power loss;
- macOS and Windows.

Open items:

- a salvage tool for D1-damaged legacy stores;
- the R-27 RSS plateau;
- the −6.5 % single-run capacity difference in R11-3;
- the git worktrees `/home/user/nmm-old` and `/home/user/nmm-base` are local diagnostics only.

---

## Session 9 — 2026-12-12 — Phase 1 closure: owner decisions (documentation only)

- **Branch:** `claude/great-johnson-h7499s`. Not merged, no PR.
- **Start:** `c5d0d2d`, the end of Session 8.
- **Goal:** record the owner's decisions on the four questions Phase 1.6 raised, write the
  prospective acceptance contract, update the external handoff, and close Phase 1.
- **Constraints (owner):**
  - Candidate `87ecf72` stays frozen.
  - No production code changes. No Phase 1.7.
  - No B2 rerun, no V1 or soak, no S3/R2 campaign, no further performance experiments.
  - The historical Phase 1.6 report and matrix are preserved.
- **Records:** [ADR-0001](adr/ADR-0001-phase1.6-owner-decisions.md),
  [ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md),
  [EXTERNAL_VALIDATION_HANDOFF.md](EXTERNAL_VALIDATION_HANDOFF.md) §5–§6,
  [PHASE1_CLOSURE.md](PHASE1_CLOSURE.md) §0.1.

### Timeline of events

**S9-E01 · DECISION (owner).** V6′ is approved as the permanent successor of V6 for future
campaigns. The Phase 1.6 V6 FAIL stays in `bench-results/p1.6/acceptance.json`, which this
session did not modify; its sha256 was checked before and after the prospective script ran.

**S9-E02 · DECISION (owner).** G-WP99, G-FRESH and G-MAINT become mandatory engineering gates.
Their text is copied verbatim from PHASE1.6_PLAN.md §4.2 into ACCEPTANCE_CONTRACT.md §3.

**S9-E03 · DECISION (owner).** The canonical tie order (score desc, namespace asc, fragment hash
asc) is accepted as a compatibility change. It is documented in ARCHITECTURE.md §16.8 and
INVARIANTS.md I-R1. Risk R-24 becomes an accepted contract.

**S9-E04 · DECISION (owner).** B2 is EXTERNAL VALIDATION REQUIRED. The local FAIL, its raw data
and R-23 are preserved. The external protocol constraints are written down: warm and cold
conditions are both preregistered, the margin stays 1.10, and no observation is discarded or
rerun selectively (EXTERNAL_VALIDATION_HANDOFF.md §5).

**S9-E05 · RESULT [read].** The score tolerance is documented as the owner requested:

- Relative 1e-6 (`bench/p16/v6_compare.py`). It is used only to classify differences against
  older binaries as equal-score reorderings.
- Canonical correctness is exact: score bit patterns in `determinism.rs`, and equal capture
  sha256 (`fa553deb…`) for the candidate against the reference and across builds.
- The historical V5 harness rounds scores to 4 decimals, and that rule is unchanged.
- Independent confirmation of the 1e-6 bound is left to future validation.

**S9-E06 · RESULT [measured from existing evidence].** `bench/p16/prospective.py` applies the
new contract to the Phase 1.6 evidence and writes `bench-results/p1.6/acceptance-prospective.json`.

- Every required gate passes, including V6′ and the three engineering gates.
- B2 is pending, so the verdict is **NOT GO — PENDING EXTERNAL VALIDATION (B2)**.
- The result is informative: V6′ was preregistered before any Phase 1.6 measurement but was
  approved after its results were seen.

**S9-E07 · DECISION (verdicts).**

- Historical local core stability: **FAIL**, unchanged.
- Prospective local core stability: **NOT GO**, pending B2.
- Remote durability: BLOCKED.
- Portability: PARTIAL.
- Production readiness: **NO-GO**.

### Rejected

- **Marking the Phase 1.6 V6 result as PASS retroactively.** Rejected by the owner: historical
  results are never reclassified.
- **Issuing a prospective GO.** The new verdict rule counts a pending pinned regression as not
  passing.

### Handoff

Phase 1 is closed locally. Candidate `87ecf72` (sha256 `ac1ace25…12ac`) is frozen.

The next work belongs to external validation environments:

- the B2 warm and cold campaign;
- V1, 24 h endurance;
- real R2 and S3;
- power loss;
- Windows and macOS;
- confirmation of the 1e-6 tolerance.

Each item has a procedure in EXTERNAL_VALIDATION_HANDOFF.md. Any future phase starts from
ACCEPTANCE_CONTRACT.md.

---

## Session 8 — 2026-12-11 — Phase 1.6: Deterministic Core & Bounded Maintenance

- **Branch:** `claude/great-johnson-h7499s`. Not merged, no PR.
- **Start:** `7652be7`. Its tree reproduces the Phase 1.5 frozen candidate `90e446c` bit for bit, because `90e446c` and the closure evidence `c111cac` became unreachable after the Phase 1.5 squash. Historical reference: Phase 1.4 `e8eeafa`.
- **Goal (from the brief):** resolve the Phase 1.5 blockers before Phase 2, with no new features. The blockers were R9-3 write amplification, R11-3/V4 recovery, V5 rebuild equality and V6. The brief set five workstreams:
  - A: causal instrumentation first.
  - B: split-phase maintenance.
  - C: write-amplification arms.
  - D: deterministic retrieval.
  - E: acceptance and closure, with immutable historical gates.
- **Constraints:**
  - V1 (24 h) is not run, and no substitute is run.
  - No threshold changes after a result.
  - No CPU-heavy campaigns concurrently with performance runs.
  - No production-readiness claim.
- **Environment:** the Phase 1.5 host (4 vCPU, 15 GiB, Linux 6.18, ext4), rustc 1.99.0. No S3/R2 credentials, no Windows or macOS host, no power cuts.
- **Report:** [PHASE1.6.md](PHASE1.6.md). **Plan (frozen at `e913de2`):** [PHASE1.6_PLAN.md](PHASE1.6_PLAN.md). **Matrix:** `bench-results/p1.6/acceptance.json`. **Closure:** [PHASE1_CLOSURE.md](PHASE1_CLOSURE.md) §0. **Handoff:** [EXTERNAL_VALIDATION_HANDOFF.md](EXTERNAL_VALIDATION_HANDOFF.md).
- **Final candidate:** `87ecf72`, sha256 `ac1ace251ac3…12ac`. Measured candidate: `dea6414`, sha256 `dd36aa8b66bb…9c6e`.

### Timeline of events

**S8-E01 · DECISION.** Hypotheses HA1, HB1, HB2, HC1, HD1 and HD2, the arms, the thresholds and the stopping rules were frozen in PHASE1.6_PLAN.md before any production change (`e913de2`). Three amendments followed:

- A1: the C4 trigger.
- A2: the C2 time window only.
- A3: C1 as update-sized writers.

Each amendment was written before the first measurement of its arm, and none changes a gate.

**S8-E02 · LIMITATION.** The Phase 1.5 baseline hash `409d14e9…` did not reproduce, because release builds embed absolute paths. The baseline was rebuilt as `nmm-base16` (`f5ef4b1f…45ae`) and re-measured in every paired campaign. All 8 datasets match Phase 1.5 (`datasets-verify.txt`).

**S8-E03 · RESULT [measured] (HA1 supported; Phase 1.5 belief refuted).** Write attribution, using categorised counters and a counting Tantivy directory, on one 120 s M1-mix run of Phase 1.5 behaviour: 161 KB per PUT. Catalog checkpoints account for 77.3 % of attributed bytes, Tantivy commit for 8.1 %, Tantivy merge for 7.0 % and manifests for 7.0 % (`diag/a1-attribution.jsonl`). This refutes S7-E10's belief that "per-commit index updates dominate".

**S8-E04 · RESULT [measured] (HB1 confirmed).** Of 11.81 s of writer-thread maintenance, `merge_install` took 11.69 s, of which 10.0 s was the catalog rebuild in `refresh`. The maximum pause was 313 ms and PUT p99 was 300.6 ms.

**S8-E05 · RESULT [measured] (HD1 supported).** V5 diagnosis on `nmm-final`: 73 of 280 lists differ, and every difference is an equal-score reordering. A rebuild compared with another rebuild differs in 71 lists. With the canonical collector, 0/280 differ (`diag/d1-v5-final.json`, `d2-v5-canonical.json`). HD2 (custom BM25 statistics) was therefore not needed.

**S8-E06 · ERROR → FIX.** The first canonical collector differed from the exhaustive reference by 1 ULP on `alpha bravo charlie`. The cause was that Block-Max WAND sums term scores in a different order than the union scorer. The fix rescores kept candidates with the plain scorer and sets the pruning slack to 2^-12. Regression test: `determinism.rs`, with three builds × 380 queries. In it, the legacy collector differs between builds in 10 cases and the canonical collector in 0.

**S8-E07 · RESULT [measured] (HB2 confirmed).** Arm B, split-phase merges with slot-table installation: writer maximum pause 3.7 ms and PUT p99 11.5 ms, against 313 ms and 300.6 ms before. Bytes per PUT were 172 KB, about unchanged.

**S8-E08 · RESULT [measured] (C arms).**

- **C4**, checkpoint by uncovered segments: 79.7 and 91.8 KB per PUT in two reps.
- **C2**, 1 s index batching: 47.8 KB per PUT, freshness p99 1.10 s.
- **C1**, update-sized writers: 30.6 KB per PUT.
- **C3** was rejected without a screen, because Tantivy merge output is about 0.7 KB per PUT.
- **strace attribution:** syscall payload is about 10 KB per PUT and touched pages about 29 KB, against about 48 KB of `write_bytes`. The rest is filesystem metadata from file churn (`diag/strace-c2.json`). **[measured]**

**S8-E09 · DECISION.** The planner's first-group exception was removed, not proven. The bound is now min(segment target, max input), and options with bound < 2 × small_bytes are refused. A split-phase case and valid-only merge options were added to the store model.

**S8-E10 · ERROR → FIX (own).** Counting merge disk reservations against `--max-store-bytes` made `writes_refused_for_space…` fail 2/3. The fix counts reservations against physical free space only. This happened before the freeze.

**S8-E11 · ERROR → FIX.** `store.merge.before_manifest` was not reached on the serve split-phase path. The hook was moved into `publish_merge`, the candidate was re-frozen as `dea6414`, and R9-3 was restarted from scratch.

**S8-E12 · RESULT [measured] (acceptance on `dea6414`).**

- **R9-3 PASS:** 0.1492 [0.1402, 0.1570]; drained check 0.1493.
- **G-FRESH PASS:** p99 ≤ 1.101 s.
- **G-MAINT PASS:** at most 3.5 s with debt and no merge.
- **G-WP99 PASS:** 0.744 [0.643, 1.017].
- **R11-3/V4 PASS:** capacity 1,703 req/s; the baseline also passes.
- **V5 PASS:** 0/280.
- **Ingest P-NI PASS.**
- **LongMemEval PASS.**
- **10,000-seed model PASS.**
- **SIGKILL PASS:** 53/57 reached, 0 lost.
- **Overload PASS:** 9/9.

**S8-E13 · RESULT [measured] — FAIL (B2).** Churn retrieval P-NI: p95 0.973 [0.837, 1.365], so the upper bound is above 1.10. The width comes from candidate rep 1 (13.3 ms). The cold page cache of a freshly built store is a hypothesis **[untested]**. The gate was not rerun, as the protocol requires (`accept/b2/`).

**S8-E14 · RESULT [measured] — FAIL (V6 as written); V6′ PASS (proposed).** Hit lists differ from the baseline in 576/1,200 lists on the base store and 561/1,200 on the candidate store. Every difference is an equal-score reordering: 0 differences of any other kind. The candidate equals the reference collector 1,200/1,200 on both stores and is identical across two builds. The baseline's own two builds differ in 455 lists. Storage is within ±0.1 % (`accept/v6/`).

**S8-E15 · ERROR → FIX (own, harness).** These were harness errors, not product defects:

- `v6_hits.py` imported `churn.py`, which ran its `main` at import.
- The baseline rejected `--maintenance-secs`.
- `v6_compare.py` rounded scores to 5 decimals, which split 1-ULP pairs into 84 false "other" differences; it now compares with a relative tolerance of 1e-6.

All three were fixed before the reported V6 numbers.

**S8-E16 · ERROR → FIX (product, found by the campaign).** The disk-pressure harness passes a 2 MiB merge budget, and `dea6414` refused to start with it (`small-budget-on-dea6414.txt`). Candidate 2, `87ecf72`, clamps `small_bytes` to bound/2 instead, with the regression test `a_small_merge_budget_starts_and_merges_within_it`. The following gates were rerun on `87ecf72`:

- disk pressure: 9/9 PASS;
- overload tests: 10/10;
- workspace tests: 110/110 pass;
- R9-2: PASS, 48.1 MB vs a 104.3 MB bound.

The change reaches no code path with default options, so the other gates carry over.

**S8-E17 · DECISION (verdicts).**

- **Local core stability: FAIL.** V6 as written and B2 fail. The three Phase 1.5 blockers pass.
- **Remote durability: BLOCKED.**
- **Portability: PARTIAL.**
- **Production readiness: NO-GO.**

V6′ and the proposed gates go to the owner and are not substituted for the historical gates.

### Rejected approaches

- Rebuilding the catalog after a merge on another thread. The slot table removes the rebuild instead.
- Persistent index writers. They cannot change the commit or segment count (A3).
- C3 merge-policy tuning.
- Reservations counted against the store budget.
- Removing fsyncs, or deferring work past the end of the benchmark. Both are forbidden by the brief, and neither was tried.

### Handoff

- **State:** final candidate `87ecf72`, built and hashed; all evidence is in `bench-results/p1.6/`; docs are updated:
  - ARCHITECTURE §16;
  - INVARIANTS: I-R1, S-M3, S-M4, S-K1, S-C2;
  - RESOURCE_MODEL;
  - CONCURRENCY §6a;
  - FORMAT change-log (no format change);
  - REGRESSIONS §1.6.
- **Owner decisions:** approve V6′ and the proposed gates or reject them, and decide whether a B2 rerun with a warm-up rep is admissible (EXTERNAL_VALIDATION_HANDOFF.md §5).
- **External items:** V1 24 h, real R2/S3, power loss and portability.
- **Next technical step, if Phase 2 wants fewer bytes per PUT:** reduce file churn per index commit (R-25). This needs a format discussion first.

---

## Session 7 — 2026-12-11 — Phase 1.5: Architectural Closure & Operational Resilience

- **Branch:** `claude/zen-einstein-rb9162`. Not merged, no PR.
- **Start:** `e8eeafa` (= `origin/main`, Phase 1.4 merged as PR #5).
- **Goal (from the brief):** close the four open P0 risks without new features.
  - R-5: decide ambiguous commits in place.
  - R-9: bound obsolete storage and cut write amplification.
  - R-11: bound intake with real 503s.
  - R-12: triage the Miri and TSan third-party reports.
  - Then the V1–V7 validation campaign, closure documents and four separate verdicts.
- **Scope amendment (project owner, mid-session):** V1 (24 h endurance) is not run here, and no
  shortened soak is run. Its status is DEFERRED — EXTERNAL VALIDATION REQUIRED (PHASE1.5_PLAN.md
  M2). The outcome-header change was held back until the timing campaign ended. After it, the
  final candidate was frozen and revalidated.
- **Environment:** the Phase 1.4 host (4 vCPU, 15 GiB, Linux 6.18, ext4 on a virtual disk),
  rustc 1.99.0 plus nightly for Miri and TSan. No S3/R2 credentials (none were looked for), no
  Windows or macOS host, no physical power cuts.
- **Report:** [PHASE1.5.md](PHASE1.5.md). **Phase 1 closure:** [PHASE1_CLOSURE.md](PHASE1_CLOSURE.md).
  **Plan with frozen gates:** [PHASE1.5_PLAN.md](PHASE1.5_PLAN.md). **Acceptance matrix:**
  `bench-results/p1.5/acceptance.json`. **Endurance handoff:**
  [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md).
- **Final candidate:** `90e446c`, `nmm-final` sha256 `32671442c6a1…7632`.

### Timeline of events

**S7-E01 · DECISION.** Baseline `nmm-base` (`409d14e9…`) was built from `e8eeafa`, and its tests
pass. Hypotheses H1–H4 and every gate were written to PHASE1.5_PLAN.md before any production
change (`74a44b0`).

**S7-E02 · RESULT [measured] (R-5).** `same_store_commits_again_after_an_ambiguous_commit_error`
fails on the baseline ("manifest 2 already exists", `r5-regression-on-baseline.txt`). It passes
after operation ids in manifests and in-place reconciliation (`36e4696`): every commit is `Ok`,
`Aborted` or `Indeterminate`. The store model, run for 10,000 seeds with faults, found 0
failures (`model/gate-e7cc51a.txt`).

**S7-E03 · RESULT [measured] (R-12).** Both third-party reports were reproduced and minimized.

- crossbeam-epoch 0.9.21 Stacked Borrows: fixed on upstream `main`, not on `v0.8-next`.
- oneshot TSan: replacing the fences with acquire loads gives 0 reports, and Miri's race
  detector is clean, so it is classified as a fence-modelling false positive with that evidence.

Details in CONCURRENCY.md §7.

**S7-E04 · ERROR → FIX (F15-6).** `descriptor_exhaustion_does_not_stop_the_server` failed
intermittently (1/3, then 1/15). The cause was `try_clone().unwrap()` in tiny_http's socket split,
which panics the accept thread under `EMFILE`. The test was made deterministic at descriptor
limits 63 and 64, where it fails 4/4 without the fix. tiny_http patch 3 fixed it (`f0c70fe`,
`r11-clone-emfile-before-fix.txt`).

**S7-E05 · ERROR → FIX (F15-7).** The first real-ENOSPC run gave 887 "writer unavailable"
responses. `eprintln!` panicked the writer thread because the log was on the full disk.
`elog!` replaced it, and the test with stderr on `/dev/full` fails 3/3 before the fix and
passes after (`4907c42`). ENOSPC during a commit now answers 507 `aborted` (F15-8).

**S7-E06 · ERROR (own).** The first space-reclaim test passed trivially: the retried body was
smaller and fitted under the budget. It now retries with the same size. Likewise, the first
R9-2 growth check was tautological; it now compares the total against live bytes (±10 %).

**S7-E07 · RESULT [measured] (R9-1, R9-2).**

- Model with merges, GC and GC faults, 10,000 seeds: 0 failures (`model/gate-d4bc066.txt`).
- Bounded run: obsolete bytes peaked at 49.5 MB against a 105.3 MB bound (`r9/bounded.json`).

**S7-E08 · RESULT [measured] (R9-3 secondary).** Sequential 4 KiB PUTs into an empty store,
5 ABBA reps (`r9/sustained.jsonl`):

- bytes written: 0.106× the baseline;
- **p99 PUT latency 2.00× [1.85, 2.12]**, caused by merges inline on the writer thread (R-16).

**S7-E09 · RESULT [measured] (R9-3 primary) — FAIL.** P1-C mix on the scale store, 5 ABBA reps
(M1): bytes per acknowledged PUT 0.789× [0.744, 0.865] against a threshold of ≤ 0.2
(`r9/mix.jsonl`).

**S7-E10 · HYPOTHESIS refuted (H2).** H2 assumed that manifest bytes dominate the bytes written
per commit. They do on an empty store, but not under the mix, where manifests are about 50 MB of
about 630 MB **[modelled]** and most of the rest is the per-commit index update.

**S7-E11 · RESULT [measured] (R11-3).** Capacity was 1,238.7 req/s for the candidate and
1,367.6 req/s for the baseline (one calibration run each). At 200 %:

- every request accounted for, every 503 with `Retry-After`;
- goodput 0.927 (candidate) vs 0.987 (baseline).

**Recovery at 50 % fails for the candidate:** about 11 p99 spikes in 30 s (up to 125 ms) against
11 commit-count merges in the same window. The baseline passes (`r11/`).

**S7-E11b · RESULT [measured] (R11-3 on `nmm-final`) — FAIL.** Capacity 1,224.7 req/s.

- Every request accounted for; at 200 %: 35,919 × 503, all with `Retry-After`; 147 client
  connection errors = 147 server sheds; goodput 1.013.
- Recovery fails again: 7 late seconds, up to 100.7 ms, with 12 merges in the 30 s phase.
- At 100 % of measured capacity: 2,766 × 503 against the baseline's 38 (`r11/final/`).

**S7-E12 · RESULT [measured] (V5) — FAIL.** 120 s of concurrent load had 0 errors, 82,277
byte-exact citations and every acknowledged token found. But 71 of 280 hit lists differ from a
fresh rebuild (`v5/v5.json`).

**S7-E13 · EXPERIMENT → RESULT [measured] (V6 hit lists).** The B2 hit-list hashes differed
between binaries. Swapping stores showed that the baseline on the candidate's store gives the
candidate's hash, and the reverse also holds (`b2/*-on-*store.json`). The difference comes from
separately built stores, not from the code.

**S7-E14 · RESULT [measured].** The baseline's own fresh LongMemEval builds from identical input
differ in context-budget output and index size (`v6/lme-base-repeat.txt`). This supports S7-E12
and S7-E13 being a pre-existing build-dependence of the index (risk R-20). The mechanism is not
isolated.

**S7-E15 · RESULT [measured] (V6).** V6 is PARTIAL:

- passing parts: ingest P-NI 1.054 [0.936, 1.054]; B2 p95 0.983 [0.953, 1.077]; recall identical;
  citations byte-exact;
- clause not met: "stored bytes identical". The baseline varies by 2.2 KB between its own runs,
  and manifests grew 41 B each from the operation id.

**S7-E16 · DECISION (scope amendment M2).** The project owner deferred V1 to external
infrastructure. No soak was run, and `soak.py` reports `NOT-A-V1-RESULT` below 24 h.

**S7-E17 · RESULT [measured] (final candidate).** The outcome-header change (F15-8) was applied
after the timing campaign and frozen as `90e446c`. On `nmm-final`:

- workspace tests pass (`workspace-tests-final-candidate.txt`), including the 9 overload tests;
- disk pressure 9/9 (`disk-final/`);
- SIGKILL: 49 of 57 point/hit pairs, all invariants hold (`crash/sigkill-final.json`);
- R11-3 rerun: see S7-E11.

**S7-E18 · LIMITATION.** Not done:

- V1 (deferred);
- real R2/S3 (no credentials);
- power loss;
- Windows and macOS execution;
- V7 at 10M fragments and competitive engines;
- 8 index-checkpoint kill points not reached;
- R-21 (verify's checkpoint fallback after merges) not investigated.

### Decisions and rejected approaches

- **Kept despite FAIL:** every pre-registered threshold. No threshold was changed after a
  result.
  - R9-3, V5 and the R11-3 recovery are reported as FAIL.
  - V6 is reported as PARTIAL.
- **Rejected:**
  - moving merges off the writer thread to remove the latency spikes: it needs a new ordering
    argument, and the brief forbids new architecture;
  - shortening V1 into a substitute soak (owner's amendment).
- **Method:** the outcome-header change was kept as a patch file during the campaign, so the
  timing runs used one binary (`nmm-cand4`). The change touches only response codes and headers,
  and every gate it affects was rerun on the final binary.

### Handoff

**State:** final candidate `90e446c` / `32671442…`.

- Local core stability: **FAIL**. R9-3, R11-3 and V5 fail; V6 is partial.
- Remote durability: **BLOCKED**.
- Portability: **PARTIAL**.
- Production readiness: **NO-GO**.

No lost acknowledged write, corruption or memory-safety defect is open. Everything is pushed on
`claude/zen-einstein-rb9162`.

**Next session, first:**

1. Run V1 externally per V1_ENDURANCE_HANDOFF.md.
2. Run the real S3/R2 tests (R-18).
3. Merge latency (R-16): bound the merge work done inline, or design merges off the writer
   thread with an ordering argument. Then rerun R11-3 and the sustained reps.
4. Write amplification in the mix: measure per-file I/O to attribute the index's share, then
   decide whether index updates should batch across commits.
5. Decide whether cross-build retrieval determinism is required (R-20), and redefine V5's
   criterion only before a new run.

## Session 6 — 2026-12-11 — Phase 1.4: Core Consolidation & Deterministic Stability

- **Branch:** `claude/gifted-einstein-hze4ul`. Not merged, no PR.
- **Start:** `4355268` (= `origin/main`, Phase 1.3 merged as PR #4).
- **Goal (from the brief):** consolidate, not add features.
  - P0-A: audit checkpoint safety.
  - P0-B: byte-weighted budgets without regressing the Phase 1.3 churn result.
  - P0-C: a deterministic correctness lab (≥ 10k model seeds, Loom, Miri, fuzzing, sanitizers,
    SIGKILL at commit boundaries).
  - P1: decomposition, I/O characterization, open-loop load, scale, portability.
- **Environment:** the Phase 1.3 host: 4 vCPU Xeon @ 2.3 GHz, 15 GiB, Linux 6.18, ext4 on a
  virtual disk, rustc 1.99.0 plus nightly for Miri, cargo-fuzz and TSan. No `perf` and no PMU.
  cgroup v1 memory child groups are creatable. No S3/R2 credentials, and none were looked for.
- **Report:** [PHASE1.4.md](PHASE1.4.md). **Plan with frozen gates:**
  [PHASE1.4_PLAN.md](PHASE1.4_PLAN.md) (amendments M1–M5, each made before the run it
  governs). **Acceptance matrix:** `bench-results/p1.4/acceptance.json`.

### Timeline of events

**S6-E01 · RESULT [measured].** Baseline frozen: `nmm-base` (sha256 `8b83da58…`) built from
`4355268`, corpora re-verified (`datasets-verify.txt`), and the Phase 1.3 tests pass on the
baseline. Gates and hypotheses H1–H5 written to PHASE1.4_PLAN.md before any measurement.

**S6-E02 · ERROR (baseline defect F1) [measured].** A second `Index` on the same directory (for
example `nmm search` while `nmm serve` runs) ran the writer's recovery. It could truncate a side
log whose "torn" tail was the writer's in-flight append, and it wrote checkpoints. Found by
auditing who may mutate index files. Tests `non_writer_instance_never_truncates_an_in_flight_side_log`
and `non_writer_instance_never_writes_checkpoints` fail on `4355268`. **FIX:** `index/WRITER.lock`,
and non-holders are read-only ([AUDIT.md](AUDIT.md) §Phase 1.4).

**S6-E03 · ERROR (baseline defect F2) [measured].** A crash between creating a temporary
checkpoint and renaming it leaked the file forever. **FIX:** immutable checkpoint generations
`frags.<len>.<nonce>.ckpt`, never renamed over a mapped file, with writer-only GC of temporaries
and superseded generations (I-IX2, I-IX6). Test `writer_removes_temporary_checkpoint_leftovers_after_a_crash`.

**S6-E04 · DECISION.** Byte budgets: a strict `Budget` with RAII charges, and a generic
`PartCache<V>` (single flight, revive, eviction of unpinned entries only) extracted from
`lib.rs`. Extraction made Loom possible on the production code. Tantivy mmaps and reader heap
are *not* charged, only bounded by `max_open` (RESOURCE_MODEL.md, R-4).

**S6-E05 · RESULT [measured] (gate B2: FAIL).** Phase 1.3 churn, 5 alternating warm reps.
Candidate p95 per rep: 10.57 / 9.57 / 9.92 / 9.64 / 9.85 ms. Baseline: 11.57 / 10.48 / 9.86 /
9.97 / 9.99 ms. Hit lists are identical in all 10 runs, and VmHWM ≤ 234 MiB. The fail is a
host-level margin, not a regression: the unchanged Phase 1.3 code measures a median of 9.99 ms
here, against 8.98 ms in Session 5. Thresholds were not changed (`b2.tar.gz`).

**S6-E06 · ERROR (own, method).** The first B2 run dropped the page cache before every run,
which is not the Phase 1.3 method. Kept as the supplementary `b2-cold` (amendment M1), and the
gate run was repeated warm.

**S6-E07 · EXPERIMENT → DECISION [measured].** The first B3 sweep had strict admission without
waiting: 0 over budget, but 7–83 % 503s, because in-flight searches pin partitions. That sweep
was also contaminated by a concurrent build, and is kept as `b3-exploratory-nowait`. Added a
bounded admission wait (100 ms default, `NMM_INDEX_ADMISSION_WAIT_MS`). In b64k4 with 4
clients, 503s fell from 500 to 119. Final B3: **0 of 1,226 samples over budget** across 60
cells, with 0 rejections in real-namespace cells (`b3.tar.gz`, `b3-diag.tar.gz`).

**S6-E08 · LIMITATION [measured].** Replica namespaces used to reach 4–8× working sets search
slowly (p50 8.2 ms against 0.6 ms): search on a namespace with no visible fragment widens to
exhaustion (AUDIT O1, risk R-P1). The replica cells' latency is therefore not representative
(amendment M3).

**S6-E09 · RESULT [measured] (gate B4: PASS).** 1,500 s, 340,692 queries. Peak RSS over the last
10 % is +6.1 MiB above the 10–20 % window (statistic fixed in M5 before the run, limit +16 MiB),
with 0 budget samples over the limit (`b4/verdict.json`).

**S6-E10 · RESULT [measured] (C1, C2).** Store model: seeds 0–9,999 pass, with fault injection at
7 commit boundaries (4 shards of about 2,270 s). Index model, against a fresh rebuild: seeds
0–323 pass. Loom: 5 models at preemption bound 3, and 3 deliberate mutations were each caught.

**S6-E11 · ERROR (environment, own).** The disk filled twice. The first time, 8.1 GB of
manifests in the SIGKILL store plus the Miri target killed the first 10k-seed shards at 827 s.
While cleaning up, I deleted a live SIGKILL store, and that run was discarded and redone. **FIX:**
the SIGKILL harness now runs `gc` plus a re-verify after every point (`post_gc_verify_errors`).
The second time is S6-E16.

**S6-E12 · ERROR (harness) → FIX.** SIGKILL v1 reported 2–5 "lost acknowledged writes" from
`store.commit.after_manifest` on. These were later, unacknowledged PUTs to the same key that
became durable: a correct ambiguous outcome. The harness now tracks pending sets per key. Main
campaign: 37/42 kills landed, 95,115 acknowledged PUTs, 0 lost. The checkpoint supplement on a
fresh store per point: 12/12 landed, 42,701 PUTs, 0 lost (`sigkill-main.json.gz`,
`sigkill-ckpt.json.gz`).

**S6-E13 · RESULT [measured] (C4, C5).**

- Fuzzing: 7 targets × 30 min with ASan, about 286M executions, 0 crashes. `range` and `codec`
  plateau within seconds (R-6). An LSan report on `range` was the target's own intentional
  fixture leak.
- TSan: 59/59 tests pass, and all 8 reports are in the `oneshot` crate under Tantivy, which
  synchronizes with fences TSan cannot model. They are classified as false positives [read:
  R14-8], not proven so.
- The lifecycle test failed under TSan because it compared hit lists in tie order. Tantivy's
  tie order depends on segment layout, so it is a test-oracle defect, now compared tie-aware.

**S6-E14 · RESULT [measured] (C3) + LIMITATION.** Miri, Stacked Borrows: `nmm-core` record,
manifest, segment and fault tests 5/5; `nmm-index` budget, cache and side-table checkpoint tests
7/7.

Unsupported under Miri, and the `cfg(miri)` changes made for each:

- the zstd FFI test (excluded);
- directory fsync (a no-op under Miri);
- rayon hashing: Miri hashes on one thread, with the same digest. Under rayon, Stacked
  Borrows reports UB inside `crossbeam-epoch` 0.9.21, which is third-party, risk R-12. Under
  Tree Borrows the run passed that point but did not finish in 2 h.

Two tests were too slow at full size, so Miri runs them with fewer seeds and a sparser stride.
The first full run sat for more than an hour in one test before I scaled it. Evidence:
`correctness/miri.txt`, `miri-logs.tar.gz`.

**S6-E15 · ERROR (baseline defect H1, in a dependency) [measured].** P1-C open-loop run 1 showed
single searches taking the full 30 s of a cell, while p99.9 was ≤ 55 ms. Hypothesis: something
tied to cell boundaries. Diagnostic cells on a fresh server did not reproduce it. Reading
tiny_http 0.12.0 (the latest release) found the cause. `TaskPool::spawn` queues a connection
task when *any* thread counts as waiting, including threads already woken for an earlier task,
so a burst strands connections until another closes. A targeted reproduction
(`conn_burst.py`) showed stranding in 14 of 80 rounds. The new test `http_conn_burst` fails
with 4 of 8 stranded. **FIX:** vendored `third_party/tiny_http` with a one-rule patch, applied
through `[patch.crates-io]`. After it: 0 of 80 rounds and the test 10/10. P1-C was re-run on
the fixed binary: below capacity p99 ≤ 32 ms, goodput held at 120–200 %, and recovery was
immediate.

**S6-E16 · LIMITATION [measured].** `serve` never runs GC, and each commit writes a full
manifest (0.75–1.5 MB on the scale store). The P1-C run left about 15 GB of superseded
manifests, and the next attempt filled the disk (PUT 500s; discarded). AUDIT O4, risk R-9.

**S6-E17 · LIMITATION [measured].** No 503 at any P1-C load: the intake queue peaked at 122 of
256 with ≤ 128 connections. The bounded queue limits server memory, but shedding was not
exercised (AUDIT O5, R-11). Hypothesis H4 ("unbounded write queue") was only half right: the
committer channel was already bounded structurally.

**S6-E18 · RESULT [measured] (P1-B).** fio (5 reps) plus a commit-path probe:

- fdatasync ≈ 90 µs, which suggests a host write cache;
- link or rename publication 0.2–0.3 ms;
- cold 4 KiB read ≈ 45 µs against ≈ 1.2 µs warm.

I/O is not the bottleneck of the measured workloads. Power-loss durability cannot be verified
from inside this VM (R-7).

**S6-E19 · RESULT [measured] (portability).** aarch64 Linux under qemu-user: 77 pass, 0 fail.
Windows: 13 test binaries compile, but Wine 9.0 is broken, so not executed. macOS: no SDK.

**S6-E20 · RESULT [measured] (confirmatory B2 on the final binary).** Same method on `nmm-h1` (`74aac07b`), labelled confirmatory, so it
does not replace the gate run. Median p95 is 9.90 ms (final) against 9.94 ms (baseline), and
both binaries have 2 of 5 reps above 10 ms (range 8.8–12.3 ms). Hit lists are identical in all
10 runs. The 10 ms threshold sits inside this host's spread, and the final code does not
regress (`b2-confirm-final.tar.gz`).

**S6-E21 · LIMITATION.** Not done: P1-D (10M fragments, competitors, LongMemEval), real R2/S3
(no credentials), Windows and macOS execution, the `store.rs` split (no independently testable
boundary, ENGINEERING.md §5), counter-based profiling (no PMU).

### Decisions and rejected approaches

- **Rejected:** strict admission without a wait (7–83 % 503s) and renaming checkpoints in place
  (unsafe on Windows with mapped readers). A full rustfmt of `lib.rs` and `lifecycle.rs`
  was also rejected, to keep the diffs scoped (AGENTS.md).
- **Kept despite FAIL:** the B2 thresholds. Amendments M1–M5 changed methods (warm cache,
  separate stores, replicas, backpressure, B4 statistic), never thresholds, and each was
  written before its run.

### Handoff

**State:** verdict **PARTIAL**. The only failing P0 gate is B2's absolute latency threshold (1
of 5 reps at 10.57 ms, no regression). Defects F1, F2 and H1 are fixed with regression tests,
and no corruption, lost write or memory-safety defect is open. Everything is pushed on
`claude/gifted-einstein-hze4ul`.

**Next session, first:**

1. B2 margin: keep hot partitions resident under count pressure, or make reader open cheaper.
   Then re-run B2 with a fresh 5-rep set.
2. Automatic manifest GC in `serve`, or an incremental manifest (R-9).
3. Short-circuit search on namespaces with no visible keys (R-P1).
4. P1-D at 10M fragments.
5. A Windows runner for the checkpoint path.

## Session 5 — 2026-12-11 — Phase 1.3: Precision Engineering & Native Core Optimization

- **Branch:** `claude/festive-franklin-fpf2dl`. The brief named `phase-1.3`, but this session can
  push only to its assigned branch. Not merged, no PR.
- **Start:** `ae04bd3` (= `origin/main`; Phase 1.2 merged as `af9dae9`).
- **Goal (from the brief):** freeze and reproduce Phase 1.2, then remove the cache-churn
  blocker (384 ms p95). Evaluate native kernels, harden correctness, check portability, and
  issue verdicts per workstream.
- **Environment:** cloud VM, Xeon @ 2.3 GHz (AVX-512), 4 vCPU, 15 GiB, Linux 6.18, ext4,
  rustc 1.99.0. **No `perf` and no PMU** (Phase 1.2 had `perf` with cpu-clock; this container has
  neither). `drop_caches` works, so cold page-cache runs were possible. No S3/R2 credentials.
- **Report:** [PHASE1.3.md](PHASE1.3.md).

### Timeline of events

**S5-E01 · RESULT [measured].** Baseline frozen and reproduced. 57/57 tests pass. 28/28 downloads
and 8/8 corpus manifest hashes match `bench-results/p1.2/datasets.json`. The scale store rebuilt
with `nmm-base` (sha256 `ada6a1b7…`) has exactly 5,529,677 fragments. Churn p95 is 405.8 ms on the
first run and 381–410 ms over 5 reps (Phase 1.2: 384 ms). Evidence: `bench-results/p1.3/`
(`datasets-verify.txt`, `scale-build-base.jsonl`, `churn-base-r1.json`, `churn/`).

**S5-E02 · EXPERIMENT [measured].** Profiled a partition open with new instrumentation
(`NMM_INDEX_PROFILE_OPEN`). Tantivy `open_in_dir` plus reader creation costs 0.5–1.0 ms. Side-log
replay costs **64–440 ms** (≈ 9 ms per MB of log: varint decoding, two SipHash maps, Vec growth).
Conclusion: the churn cost is NMM's derived side table, not Tantivy. Phase 1.2's suggestion
("persisted side-table snapshot") targeted the right component.

**S5-E03 · DECISION.** Chose an immutable, mmapped checkpoint generation plus an in-memory delta
over the alternatives below ([RESEARCH.md](RESEARCH.md) R13-1…R13-3).

- Faster replay: still O(log).
- Heap-loading a snapshot: copies 85 MB and adds the RSS.
- Bigger cache: forbidden by the brief.
- Admission policy: does not lower the cost of a miss.

Design points:

- The layout lets search read straight from the mapped bytes (CSR occurrences, sorted
  hash/key indexes for writer dedup).
- The checkpoint is bound to the side log by its length and a tail hash, and the log stays
  authoritative.
- The body checksum is deliberately *not* checked on open (O(size)). Instead: structure checks, a
  header checksum, explicit `verify_checkpoints`, and verified delivery downstream (INVARIANTS I-IX3).

**S5-E04 · ERROR (baseline defect E1) [measured].** Found while restructuring `update` for
checkpointing. A failed update left in-memory side entries that had no log records. Retrying then
made fragments unsearchable and the partition unopenable. Detected by reasoning about
when a checkpoint may be taken, then confirmed by `failed_update_leaves_partition_consistent_with_its_log`,
which fails on `ae04bd3` (0 of 10 hits). **FIX:** discard the failed instance ([AUDIT.md](AUDIT.md)).

**S5-E05 · ERROR (baseline defect E2) [measured].** A crash between partition commits and
`meta.json` made the retry index committed versions twice. Test
`update_after_crash_before_meta_save_does_not_duplicate_occurrences` fails on `ae04bd3`
(25 vs 13 occurrences). **FIX:** the partition payload seq is authoritative.

**S5-E06 · RESULT [measured].** Exact Phase 1.2 churn workload, 5 alternating reps:

- p95 395.9 → **8.98 ms** (44×, disjoint ranges).
- Peak RSS 1,007 → 241 MiB.
- 0 differing hit lists.

Checkpoint opens take 1.2–3.9 ms warm and 8–15 ms cold. The one-time migration takes ≤ 1.03 s per
namespace, and the checkpoints add 364 MB to disk (+13 % of the index).

**S5-E07 · RESULT [measured].** Held-out equivalence against the baseline: 0/24,000 single-namespace
lists (5 reps) and 0/1,600 union lists. Hot-path p95 is unchanged or faster: trajs, trajs_extra
and nebius5_11 are faster beyond variance. The CSR-locality explanation is a **hypothesis**, not
isolated. Working sets larger than the cache: p95 at cache 2 is 5.9–9.7 ms across the four
distributions (baseline 358–373 ms, except bursty at 15.9 ms with a 305 ms p99).

**S5-E08 · EXPERIMENT → DEAD-END [measured].** K1, a blocked branch-free monotonic scan in
checkpoint validation. It was 2× faster in isolation (404 vs 695–863 µs) but made no end-to-end
difference (p95 7.43 vs 7.50 ms; 5 alternating reps, `k1-gate/`). Rejected under the pre-fixed
gate, and the scalar loop kept ([NATIVE_KERNELS.md](NATIVE_KERNELS.md)). Lesson: after B, a miss
costs only a few ms, spread over many small parts.

**S5-E09 · ERROR (own, process).** While building the K1 scalar variant, `git checkout` of
`side.rs` silently dropped uncommitted kernel edits. The measured binaries had been built before
the revert, so they were unaffected. The edit was re-applied from a saved script and the
candidate binary rebuilt and re-hashed (`nmm-c3`), so the hashes in BENCHMARKS.md match what was
measured. **Lesson:** build experiment variants from a copy, never by reverting the working tree.

**S5-E10 · RESULT [measured].** Portability:

- Native x86_64: 64/64.
- aarch64 under qemu-user: 64/64.
- Pre-AVX Westmere (emulated): init/put/search/verify all OK.
- Windows x86_64: compiles.
- macOS and Windows ARM64: blocked by C SDKs.

Fuzz: 100k checkpoint mutations, 0 panics. Storage model: 400 seeds pass.

**S5-E11 · LIMITATION.** Not done this session:

- Workstream D, ingest/reconstruction work.
- 10M fragments and the external corpora/engines.
- Open-loop overload tests.
- Loom, Miri, cargo-fuzz and sanitizers.
- Byte-weighted cache capacity.
- The `store.rs` split.
- Real S3/R2.

These are listed with next steps in PHASE1.3.md §4.

### Handoff

State: Workstream B is solved and validated; correctness fixes E1/E2 are in, and all docs are updated.
The next session should start with 10M-fragment scale (disk now allows it) and profiling of
`search_multi` against the ≤ 10 ms global target. Then Workstream D.

## Session 4 · 2026-12-11 · Rust 2024 and documentation organization

- Migrated the workspace to Rust 2024 and Cargo resolver 3. Pinned Rust and Cargo to
  1.99.0, the release line before 1.100, and kept the existing dependency lockfile.
- Moved 12 Markdown files into `docs/`, with the README and agent instructions at
  the repository root. Updated the documentation index, build guidance, and
  repository references. Historical reports retain their recorded compiler versions.
- Verified the migration on macOS with
  `RUSTFLAGS="-D warnings" cargo check --workspace --all-targets --all-features --locked`.
  Verified local Markdown link targets and ran the Phase 1.1 report generator against
  temporary copies to confirm it preserves the Phase 1.2 sections.
- Added an end-of-session rule to [AGENTS.md](../AGENTS.md) requiring both documentation
  updates and a dated history entry for implementation, research, and design work.
- Put the newest sessions first so readers can start with the current state.

## Session 3 — 2026-12-11 — Phase 1.2: Extreme Core Optimization & Independent Validation

- **Branch:** `claude/upbeat-wright-l19uir` (the Phase 1.2 branch; not merged, no PR)
- **Start:** `0632def` (= `origin/main`, Phase 1.1 merged)
- **End:** `69bc8bf` (+ this docs/tracker update)
- **Goal (from the brief):** independently audit and reproduce Phase 0/1/1.1, fix correctness
  defects before optimizing, then optimize ingest, compression, retrieval and lifecycle with
  reproducible evidence (frozen hypotheses, ≥ 5 alternating reps, held-out data), scale to
  1M/5M/10M real fragments, and issue per-workstream verdicts.
- **Environment:** cloud VM, Intel Xeon @ 2.30 GHz (AVX-512), **4 vCPU** (Phase 1.1 had 2), 15 GiB
  RAM, ~50 GB free disk, Linux 6.18.44, rustc 1.97.0, zstd lib 1.6.0. `perf` 6.8 with `cpu-clock`
  only (no hardware counters). No S3/R2 credentials; no macOS/Windows hosts.
- **Baseline binaries:** pristine `0632def` worktree build (sha256 `1b8e4df6…`) and `0632def` + A6
  arena fix (`2179a6bd…`, the comparison baseline "A", because the pristine binary cannot index on
  4 cores — see S3-E03).

### Timeline of events

**S3-E01 · DECISION.** Order of work fixed from the brief: audit → reproduce → profile → research
→ implement → benchmark → challenge → fix regressions → validate. Rule adopted: every
retrieval optimization must keep hit lists identical to the baseline on the tuning query set
(seed 1) *and* the held-out set (seed 2); gate `bench/p12/compare_hits.py`.

**S3-E02 · ERROR (own, process).** First baseline test run was contaminated: source files were
edited while `cargo test` compiled them. Detected by inconsistent failures. Impact: none reported.
**FIX:** all baseline measurements use a separate pristine worktree (`/home/user/nmm-base`).

**S3-E03 · RESULT [measured] → FIX (A6).** On 4 vCPU the baseline fails two index tests: Tantivy
needs ≥ 15 MB arena per writer thread, NMM passed 32 MiB total. Phase 1.1's "45/45 tests pass"
only holds on ≤ 2 cores (supersedes the Phase 1.1 claim in S2 handoff). Fix: 16 MiB per thread
(`3bf4bd2`).

**S3-E04 · RESULT [measured] → FIX (A1, A2).** Compaction with `prune_deleted` and
`keep_versions ≥ 2` dropped the trailing tombstone but kept older versions → deleted keys
resurrected; pruning a deleted key also reset its version counter → `v1` reused, so a published
reference could denote different bytes. Fix: tombstone always kept; earlier unprotected versions
dropped. Tests `prune_deleted_never_resurrects_a_deleted_key`,
`versions_stay_monotonic_after_prune_deleted` (fail on `0632def`).

**S3-E05 · RESULT [measured] → FIX (A3).** A transaction open across an in-process compaction
published a manifest referencing chunks the compaction dropped; the process panicked after
publication and the store would not open. Fix: validate referenced chunks against the same state
snapshot as the base manifest, `Conflict` before publishing. Test
`commit_across_compaction_never_publishes_dangling_chunks`.

**S3-E06 · RESULT [measured] → FIX (A4).** GC aged orphan segments by segment mtime; compaction
predecessors are old, so `compact` + `gc` deleted segments still needed by readers of the
just-superseded manifest. Fix: grace counts from supersession.
**ERROR S3-E06a (own):** first fix retained *every* manifest inside the grace window, which broke
`stale_writer_cannot_recreate_a_garbage_collected_manifest` (the GC fence could not advance).
Detected by the existing test. **FIX:** retain only manifests that contribute segments not
otherwise live. Test `gc_grace_counts_from_supersession_not_segment_age`.

**S3-E07 · RESULT [measured] → FIX (A5, S3).** LRU eviction could open a second partition
instance for a namespace in use (side-log truncation under a live updater, stale reader); fixed
with weak-handle revival and serialized misses. S3 ambiguous conditional-create compared payload
bytes instead of the documented `x-amz-meta-write-id`; fixed (emulator test only).

**S3-E08 · EXPERIMENT → RESULT [measured].** Independent randomized reference-model test
(`tests/model.rs`) and fault injection at every mutating I/O step of compaction/GC plus ENOSPC
(`f7e3397`). The model test independently found A1 on the baseline (seed 0, step 20). 400 × 60
clean on the branch.

**S3-E09 · RESULT [measured] (lineage).** Phase 1.1 corpora match by file count and bytes, but:
parquet URLs were unpinned (`resolve/main`), no SWE-smith extraction script existed, and the
"manifest sha256" had no recorded definition (37 candidate definitions tried on `trajectories`,
none reproduces `6aee562a…`). **DECISION:** pinned revisions (`bench/p12/fetch_p12.sh`) and a
documented manifest hash (`bench/p12/dataset_manifest.py`); `bench-results/p1.2/datasets.json`.

**S3-E10 · RESULT [measured] → FIX (N1).** HTTP harness showed every keep-alive search taking
~44 ms while the engine took ~0.6 ms: tiny_http writes header and body separately and Nagle
waited for the client's delayed ACK. Phase 1.1 reported only in-process latency, so this was
invisible. `TCP_NODELAY` on the listener: source HTTP p95 44.0 → 1.48 ms (`ca391fc`).

**S3-E11 · EXPERIMENT → RESULT [measured] (retrieval profile).** `perf` on warm text search:
zstd decode ~22 %, Tantivy BMW + heap ~30 %, BLAKE3 ~8 %. Stage split (source): index 220 µs,
resolve 6–8 µs, fetch 295 µs. Accepted: prefix decoding with verification of delivered bytes
against the fragment hash (fallback to whole-chunk content-id verification), serial single-run
reads, epoch-tagged visibility cache (`a75f92b`).
**ERROR S3-E11a (own):** first visibility cache conflated "no visible version" with "retry".
Detected in review before measurement. **FIX:** separate return values.

**S3-E12 · DEAD-END [measured].** Smaller initial Tantivy top-k (k + slack). First version
regressed trajs text p95 (budget skips force re-search); filtered version changed 4/4000 tuning
hit lists at equal-score boundaries. Reverted; Phase 1.1 `max(4k, 16)` kept.

**S3-E13 · DECISION → RESULT [measured] (cross-namespace search).** "Global ranking semantics"
defined as BM25 over the union: statistics summed via Tantivy `Bm25StatisticsProvider` [read],
exact watermark top-k merge, ties by score then namespace. Test against a reference namespace
holding the union (`c4ea9b4`).

**S3-E14 · HYPOTHESIS → DEAD-END [measured] (H-B1).** Trained zstd dictionaries per 64 KiB chunk
vs grouped 4 MiB frames, tuned on trajectories, held-out trajs_extra/swesmith: 0.45× / 0.90× of
grouped ratio; acceptance ≥ 0.8 on both failed (`dict-vs-group.json`).

**S3-E15 · RESULT [measured] (held-out retrieval, principal claim).** Seed 2, 5 alternating
reps: engine text p95 1.1–1.9× faster, p99 up to 2.1×; HTTP p95 14–49×; 0 of 50,000 hit lists
differ (Phase 1.1 corpus + grouped store) (`heldout-p11/`, `heldout-g4m/`).

**S3-E16 · RESULT [measured] (ingest regression check).** 6 workloads × 5 alternating reps: all
within variance; 24.86× / 141.20× / 166.53× reproduced; 0 verify errors (`ingest-reps.json`).
**ERROR S3-E16a (own):** `ingest_reps.py` labelled the input "warm page cache", but `bench ingest`
drops the input cache before timing. Detected while reconciling 470 MB/s (bench) with 680 MB/s
(`nmm put` wall). **FIX:** relabelled cold in script and JSON before any doc used it.
**ERROR S3-E16b (own):** the RESEARCH.md ledger row L5 first stated "chunking is not the ingest
bottleneck (compression and hashing dominate)" before any ingest profile existed. Detected on
re-read; replaced by a reference to the later profile (zstd ~35 %, FastCDC 9 %, BLAKE3 4.5 %).

**S3-E17 · HYPOTHESIS → DEAD-END [measured] (H-A1).** Prefetching the next ingest window: source
0.935×, trajs 1.00×, +60–100 MiB RSS (page-cache copies compete for the same cores).

**S3-E18 · RESULT [measured] (Phase 1.1 claim not reproduced: swesmith 11.90×).** Same bytes and
same baseline binary give 7.23× with the per-instance layout; flat 11.76×, per-repo 11.96×.
Grouped frames never cross key directories, and Phase 1.1 did not record its layout. Recorded as
a lineage gap, not a regression.

**S3-E19 · RESULT [measured] → FIX (B-C1).** Found while checking how compaction handles mixed
groups: re-encoding used the store-default zstd level instead of the namespace policy. Real data
(400 trajectory dirs, half deleted): 16.76 MiB compacted vs 13.93 MiB fresh; fixed 14.27 MiB
(`8802764`).
**ERROR S3-E19a (own):** the regression test passed with and without the fix three times
(short-range repetition, then random-word text, both insensitive to level; then the decisive
cause: `put_bytes` uses streaming `put`, which never forms group frames). Detected because the
test ran 0.16 s, far too fast for level 19. **FIX:** `put_batch` + data with matches beyond the
fast levels' window; now fails before (2.21 MB vs 1.32 MB) and passes after.

**S3-E20 · HYPOTHESIS → DEAD-END [measured] (H-B2).** Cross-directory group packing (frozen
acceptance first): swesmith 7.23× → 10.30× but random-read p95 0.27 → 0.76 ms (+180 % > 20 %
limit). Rejected as default; Pareto point recorded (`h-b2-cross-dir-groups.json`).

**S3-E21 · RESULT [measured] (known-item metric was unequal).** NMM's known-item metric counted
only the primary key; dedup puts the source in `also_in`, while standalone Tantivy matches
through duplicates. Same containment rule for both: NMM ≥ Tantivy on all 4 namespaces
(e.g. trajs 0.269 vs 0.239). This supersedes the quality-gap reading of S2-E06's Tantivy numbers.

**S3-E22 · RESULT [measured] (reproductions).** 36.06× incremental checkpoints; LongMemEval
2,914/2,914 citations, identical coverage; SIGKILL 1,774 acked / 0 lost, 15/15 atomic.
**LIMITATION:** all 15 bulk-put kills landed before commit; that test never exercises the
"all visible" side.
**LIMITATION:** LongMemEval index time drifted 10.8 → 18.7 s across runs of the same binary
(writeback); index timings are indicative only.

**S3-E23 · RESULT [measured] (portability).** aarch64 Linux: 57/57 under qemu-user (2 of them
`s3_real` skip without credentials, i.e. not executed). Windows: all test executables compile;
not executed (wine aborts on a trivial MinGW binary). macOS: not compiled (no Apple SDK).

**S3-E24 · RESULT [measured] (scale).** Real traces only, pinned and license-checked: Phase 1.1
corpus + nebius 5–11 + SWE-smith tool 1–7 + SWE-Zero 0–9 → **5,529,677 unique fragments**,
7,778,655 occurrences, 13.01 GiB logical. 10M not reached (disk). Held-out 5 reps: 0 of 80,000 hit
lists differ; largest namespace 9.8 ms HTTP p95.

**S3-E25 · HYPOTHESIS → RESULT [measured] (H-C1).** Cross-namespace search over 8 namespaces
was 24.6 ms p95 (sequential partitions). Parallel partition search with order-preserving
concatenation: 10.7 ms p95, p99 36.9 → 16.3 ms, hit lists identical (`5237be1`).

**S3-E26 · RESULT [measured] (cache churn).** `NMM_INDEX_CACHE_NS=2`, 8 namespaces round-robin:
results identical, RSS 1.0 vs 1.49 GB, but p95 384 ms vs 4.9 ms — each miss reopens Tantivy and
replays the side log (`cache-churn.json`).

**S3-E27 · ERROR (own, process).** Added a `--union` mode to `http_search.py` while the scale
reps series was running (later runs used the edited file). The change only added an unused
option and an equivalent success expression outside the timed region; disclosed here. Also,
~89 MB of uncompressed per-query dumps were committed for the first two evaluations before
switching to `.json.gz` for later ones.

### Dead ends and rejected alternatives (Session 3)

| alternative | why rejected | evidence |
| --- | --- | --- |
| k + slack initial Tantivy top-k | changes equal-score boundary hits (4/4000) | REGRESSIONS.md |
| Trained zstd dictionaries per chunk (H-B1) | 0.45× / 0.90× of grouped ratio | `bench-results/p1.2/dict-vs-group.json` |
| Ingest window prefetch (H-A1) | no gain, +60–100 MiB RSS | `bench-results/p1.2/put-ha1.jsonl` |
| Cross-directory grouping as default (H-B2) | +180 % random-read p95 | `bench-results/p1.2/h-b2-cross-dir-groups.json` |

### Open items carried forward from Session 3

| id | open item | exit criterion |
| --- | --- | --- |
| R3 | Real R2 / S3 (`tests/s3_real.rs`) | run with authorized credentials on an isolated bucket |
| C-10M | 10M real fragments | larger disk; ≤ 20 ms warm p95 |
| C-TAIL | trajs_extra (3.4 ms) and 4 MiB-grouped (5.0 ms) miss ≤ 3 ms p95 | index-stage tail inside Tantivy; grouped fetch decode cost |
| C-CACHE | partition-cache miss ~0.4 s | persisted side-table snapshot instead of log replay |
| A-COLD | cold small-file ingest 470 MB/s < 500 MB/s | profile shows compression-bound; needs a CPU-cost reduction |
| B-SWESMITH | Phase 1.1 swesmith layout unknown | record layouts in every dataset manifest (now done for Phase 1.2 corpora) |
| D-PUT | SIGKILL bulk-put test never kills after commit | add a post-commit kill point |
| F-OS | Windows execution, macOS build | native CI runners |
| Q-BENCH | MS MARCO / BEIR, Lucene, FTS5 re-run | not executed in Phase 1.2 |

### Handoff to the next session

- **State:** branch `claude/upbeat-wright-l19uir`, 57/57 tests on x86_64 Linux (55 executed, 2
  real-S3 skipped), aarch64 Linux 57/57 under qemu. No on-disk format change. Reports:
  `PHASE1.2.md`, `AUDIT.md`, `BENCHMARKS.md` §Phase 1.2, `REGRESSIONS.md`, `RESEARCH.md` ledger,
  `ARCHITECTURE.md` §12; raw results `bench-results/p1.2/`.
- **First actions:** (1) review and decide on merging the branch; (2) R3 with authorized
  credentials; (3) C-CACHE and C-TAIL; (4) 10M-fragment run on a larger disk.

## Session 2 — 2026-12-10 — Phase 1.1: Core Validation & Competitive Research

- **Branch:** `phase-1.1` (branched from `main` at `61e7abe`; merged to `main` at session end per user request)
- **Start:** `61e7abe` (Phase 1 squash-merged into `main`)
- **End:** `2550b5a` (+ docs/tracker update & merge to `main`)
- **Goal:** Independently reproduce Phase 1 baselines, conduct primary-source web research across 10 core systems topics, close major Phase 1 gaps (multi-namespace retrieval, retention-aware compaction + pins, S3/R2 spec audit, simulated power-loss testing), run competitive real-data storage & retrieval benchmarks, and issue explicit GO/PARTIAL/NO-GO verdicts per workstream.
- **Environment:** cloud VM, Intel Xeon @ 2.30 GHz (AVX2), 2 vCPU, 7.8 GiB RAM, 85 GiB free disk, Linux 6.18.65 (`x86_64`), `rustc 1.100.0`. Installed `restic 0.16.4`, `borg 1.2.8`, `zstd 1.5.5`, `pyarrow`, `zstandard`. No real Cloudflare R2 / AWS S3 credentials or macOS/Windows hosts available.

### Timeline of events

**S2-E01 · RESEARCH [read].** Closed S1-E02's research gaps by reading primary sources across all 10 required topics and recording findings in `RESEARCH.md` (commit `9497ecf`):

- Lucene Block-Max WAND (ECIR 2020 PMC7148045), SQLite FTS5 (`sqlite.org/fts5.html`), RocksDB Tuning Guide, SlateDB GC + RFC 0004 Checkpoints + RFC 0026 summary, Restic v2 format spec, BorgBackup 1.4 internals, Git packfile format (`gitformat-pack`), Zstd Seekable Format spec, VCDIFF RFC 3284, CrashMonkey/ACE (`arXiv:1810.02904`), Cloudflare R2 Conditional Operations, AWS S3 Conditional Writes, LongMemEval (`arXiv:2410.10813`).
- Key architectural takeaway from S3/R2 official specs: AWS S3 returns `412 Precondition Failed` on `If-None-Match: *` and `409 ConditionalRequestConflict` on concurrent conditional races, while Cloudflare R2 uses `409 ObjectLockedByBucketPolicy` for transient lock contention and requires writer-id metadata (`x-amz-meta-write-id`) to disambiguate lost-response retries. **[read]**

**S2-E02 · EXPERIMENT [measured] (immutable baseline reproduction).** Built Phase 1 (`61e7abe`) into `/tmp/nmm-p1-baseline` (`sha256: 30c45cde...`), verified all 40 baseline tests passed, and ran `N=5` independent repetitions (`bench/reproduce_baseline_p11.py`, `bench-results/p1.1/baseline-p1.json`) on 2 vCPUs before any code changes.

- Reproduced Phase 1 compression ratios identically: **24.86×** on SWE-agent grouped 4 MiB zstd-9 (matching Phase 1's `24.9×`), **141.20×** on 65 Tantivy snapshots (`input/physical`; `5.21×` store-internal), **6.15×** on SWE-agent default, **11.90×** on held-out SWE-smith (`SWE-bench/SWE-smith-trajectories`).
- Throughput on 2 vCPUs is `59–96 MB/s` (vs Phase 1's `558–884 MB/s` on 8 cores), bounded by zstd-3 parallel ceiling (`287.8 MB/s` on 2 vCPUs, `bench-results/p1.1/portability-and-micro.json`).

**S2-E03 · EXPERIMENT → RESULT [measured] (Workstream B: trajectory compression).** Tested 9 lossless strategies (`bench/traj_research_p11.py`, `bench-results/p1.1/traj-research.json`) on both primary SWE-agent (`871.7 MB`, 13,340 files) and independent held-out SWE-smith (`369.8 MB`, 3,013 files):

- `grouped_4m_zstd9`: **26.41×** (SWE-agent) / **12.15×** (SWE-smith).
- `grouped_16m_zstd9_ldm`: **26.44×** / **12.71×**.
- Non-random-access ceiling `whole_stream_zstd9_ldm`: **30.60×** / **13.07×**.
- **DEAD-END:** `delta_depth1_sibling_zstd9` (`17.01×` / `8.99×`) and `event_dedup_grouped_4m_zstd9` (`24.08×` / `11.39×`) both *underperformed* plain grouped frames.
- **DECISION:** `50×` lossless is empirically unreachable on completed single-file rollouts; grouped 4–16 MiB zstd-9 already captures **86%–97%** of the whole-stream ceiling. Rejected delta chains and event-level dedup to avoid unjustified codec complexity.
- **Follow-up (`bench/traj_incremental_p11.py`, `bench-results/p1.1/traj-incremental.json`):** Replaying 80 real SWE-agent trajectories as 16 incremental prefix checkpoints (`1,253` snapshots, `40.4 MB`) yielded **36.06×** (`1.43 ms` random-read p95, 0 mismatches) for NMM grouped 4 MiB zstd-9 vs **5.32×** for per-snapshot zstd-3.

**S2-E04 · DECISION → FIX (Workstream D: retention-aware compaction & pins).** Implemented `Store::compact(&CompactOptions)`, CLI `nmm compact`, snapshot/reader pins (`pin_snapshot`/`unpin`/`active_pins` under `pin/<id>.json`), and compaction-aware `Store::refresh()` (commit `9fdaa1e`).

- **Key invariant solved:** Rewriting retained records into a higher-seq compacted segment would break `Selector::AsOfSeq(old_snap_seq)` if `seq` were overwritten. Solved via backward-compatible `orig_seq: Option<u64>` (`TAG_PUT_SEQ = 4`, `TAG_DEL_SEQ = 5` in `record.rs`). Fully-live `Raw`/`Zstd`/`ZstdGroup` frames copy verbatim without re-compression; only partially-live groups repack.

**S2-E05 · DECISION → FIX (Workstream E: S3/R2 audit & simulated power loss).**

- Audited `crates/nmm-core/src/s3.rs` against official R2/S3 specs and fixed 4 concrete gaps (commit `9fdaa1e`): added `x-amz-meta-write-id`, separated R2 `409 ObjectLockedByBucketPolicy` (retryable) from AWS `409 ConditionalRequestConflict`, fixed lost-response ownership reconciliation, and streamed multipart uploads from disk in `part_size` buffers (`multipart_file`) with `404 NoSuchUpload` reconciliation.
- Implemented CrashMonkey/ACE-inspired `PowerLossBackend` (`backend.rs`, `tests/power_loss.rs`) replaying crash images at every barrier (unsynced drops, torn writes, reordered manifest detection).
- **ERROR S2-E05a (test bug):** `power_loss.rs` initially recorded `ops_after_c3` *after* `checkpoint()`, causing a false assertion on crash images between commit 3 and checkpoint. **FIX:** Captured `ops_after_c3` immediately after commit 3.
- **ERROR S2-E05b (test bug):** `compaction_and_gc_over_s3_preserves_snapshots` used seeds `1, 2, 3` with `txt(seed)` doing `seed | 1`, making `v2 == v3` (idempotent no-op, so `versions_pruned == 0`). **FIX:** Used distinct odd seeds `1, 3, 5`; test passes.

**S2-E06 · DECISION → RESULT [measured] (Workstream C: per-namespace index partitioning).** Resolved S1-E23's OPEN B3 by implementing format-v2 per-namespace partitioning (`index/meta.json` + `index/ns/<ns>/{tantivy,frags.log}`), bounded LRU partition cache (`NMM_INDEX_CACHE_NS`, default 64), and lazy loading (commit `8a875cc`).

- Built a real 4-namespace store (`source`, `swesmith`, `trajs`, `trajs_extra`: 53,942 files, 2.88 GB, **1,833,589 real fragment occurrences / 1,129,792 unique fragments**, zero synthetic duplication; 60.2 s build).
- Head-to-head vs Phase 1 monolithic index on the exact same store (`bench-results/p1.1/search-p11-*.json` vs `search-p1-*.json`):
  - `source`: `4.15 ms` → **2.24 ms** warm text p95 (**1.85× faster**; refs p95 `3.12 → 1.10 ms`, **2.85×**).
  - `swesmith`: `6.33 ms` → **3.45 ms** (**1.84× faster**).
  - `trajs`: `11.99 ms` → **5.08 ms** (**2.36× faster**).
  - `trajs_extra`: `17.79 ms` → **6.09 ms** (**2.92× faster**; refs p95 `16.99 → 5.38 ms`, **3.16×**).
- Vs baselines: **46.7×–54.1× faster** than default SQLite FTS5 (`104.65–186.74 ms` p95), **95.1×–145.8× faster** than external-content SQLite FTS5 (`212.95–503.13 ms` p95). Standalone Tantivy (stored text, latest-only, no CAS/dedup) is `~1.6 ms` faster (`0.64 ms` on `source`, `1.84 ms` on `swesmith`), cleanly separating Tantivy's BMW gain from NMM's CAS fetch + zstd + BLAKE3 verify cost.
- Concurrency sweep (`c=1, 8, 32, 64, 128` on 2 vCPUs): scales to `713–1,348 QPS` with tightly bounded RSS (`137→158 MiB` on `source`, `191→211 MiB` on `trajs_extra`).

**S2-E07 · RESULT [measured] (Workstream A: competitive storage).** Ran `bench/competitive_storage_p11.py` (`bench-results/p1.1/competitive-storage.json`) across `history`, `trajectories`, and `source`:

- `trajectories` (`871.7 MB`): NMM grouped 4M zstd-9 **24.86× @ 63.1 MB/s** > `tar+zstd3 --long=27` (`24.68×`, no random access) >> Borg zstd-9 (`6.98× @ 22.6 MB/s`) > Borg zstd-3 (`6.41×`) > Restic (`6.39×`).
- `history` (`2.06 GB`, 65 snapshots): Git packed **345.3×** (wins on pure source version history via `OFS_DELTA`) > NMM grouped **166.5× @ 95.8 MB/s** > NMM default **141.2× @ 96.3 MB/s** > Borg zstd-3 (`123.2× @ 32.4 MB/s`) > Restic (`106.8× @ 27.0 MB/s`) > `tar+zstd3 --long=27` (`65.3×`).
- `source` (`448.6 MB`): `tar+zstd3 --long=27` (`9.64×`, no random access) > NMM grouped **8.76×** > NMM default (`6.46×`) > Borg (`6.35×`) > Restic (`6.19×`).

**S2-E08 · RESULT [measured] (LongMemEval + citation check + SIGKILL crash).**

- LongMemEval (`bench-results/p1.1/longmemeval-p11.json`, all 500 questions, 470 non-abstention): added standalone fragment-level BM25 baseline and automated byte-exact citation check. Result: **2,914/2,914 (100.00%) byte-exact citations** (0 mismatches); matches standalone fragment BM25 within ~0.3–1.5 pts (beats it at 1,024 tokens: `57.1%` vs `55.6%`) and beats whole-session BM25 by `+16.0` to `+21.4` pts at 1K–2K tokens.
- 15-round SIGKILL crash test (`bench-results/p1.1/crash-p11.json`): **445/445 acknowledged HTTP writes durable (0 lost)**, **15/15 interrupted bulk PUTs atomic**, **0 verify errors**.

**S2-E09 · RESULT [measured] (Workstream F: binary & portability audit).**

- `bench-results/p1.1/portability-and-micro.json`: **11.13 MB** stripped binary (`86.98 MB` with debuginfo), dynamic deps limited to `libc`, `libm`, `libgcc_s`, 20 direct external crates (247 transitive), `3.89 ms` p50 startup, `5.23 MiB` idle `nmm serve` RSS.
- **LIMITATION:** Only `x86_64-unknown-linux-gnu` was built and executed; macOS (`x86_64`/`aarch64`) and Windows (`x86_64-msvc`) remain **[untested]**.

**S2-E10 · DECISION (verdicts).** Issued explicit per-workstream verdicts in `PHASE1.1.md`: **GO** for Workstreams A, B, D; **PARTIAL** for Workstreams C (1.83M tested; 5M–10M real fragments unverified on 7.8 GiB RAM), E (real R2/S3 credentials unavailable — **UNVERIFIED**), and F (Linux x86_64 only).

### Dead ends and rejected alternatives (Session 2)

| alternative | why rejected / abandoned | evidence |
| --- | --- | --- |
| Sibling depth-1 delta encoding for trajectories | `17.01×` (SWE-agent) / `8.99×` (SWE-smith) — strictly worse than grouped 4 MiB zstd-9 (`26.41×` / `12.15×`) | `bench-results/p1.1/traj-research.json` |
| JSONL event-level dedup + grouped frames | `24.08×` / `11.39×` — underperforms plain grouped frames; zstd's 4–16 MiB window already subsumes line repetition | `bench-results/p1.1/traj-research.json` |
| `whole_stream_zstd19_ldm` in research script | Stalled on 871 MB at 2 vCPUs (~3 MB/s); replaced with level 3 + level 9 LDM ceilings | `bench/traj_research_p11.py` |
| `50×` lossless compression claim on completed single-file rollouts | Empirically unreachable even without random access (`30.60×` / `13.07×` ceiling) | `bench-results/p1.1/traj-research.json` |

### Open items carried forward from Session 2

| id | open item | exit criterion |
| --- | --- | --- |
| R3 | Real Cloudflare R2 / AWS S3 integration (`tests/s3_real.rs`) | Run against dedicated R2 & S3 test buckets with authorized credentials |
| C-10M | `5M–10M` real-fragment retrieval scale | Run on ≥32 GiB RAM host with real multi-GB corpus (zero synthetic duplication); target ≤20 ms warm p95 |
| F-OS | Native macOS (Intel/Apple Silicon) & Windows builds | Build and run `cargo test --release` on macOS and Windows CI runners |
| R1/R2 | Manifest growth & full in-RAM catalog at `>10⁷` chunks | Incremental manifests and/or lazy segment/catalog loading |
| SEC-1 | Payload encryption at rest & server auth/TLS | AEAD chunk encryption (for parity with Restic/Borg on untrusted object storage) + native auth/TLS |

### Handoff to the next session

- **State:** Branch `phase-1.1` merged cleanly into `main`. All **45 workspace tests** pass (`cargo test --release`), SIGKILL crash test passes (`445/445` durable, `15/15` atomic), and all raw Phase 1.1 artifacts are in `bench-results/p1.1/` (17 JSON files) with `BENCHMARKS.md` and `REGRESSIONS.md` auto-generated via `python3 bench/report_p11.py`.
- **First actions for next session:**
  1. Provision a dedicated Cloudflare R2 test bucket and run `tests/s3_real.rs` to close R3 (`UNVERIFIED` → `VERIFIED`).
  2. Run `5M–10M` real-fragment retrieval evaluation on a ≥32 GiB RAM host to close C-10M.
  3. Set up cross-platform CI (macOS Intel/ARM64 + Windows x86_64) to close F-OS.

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
| --- | --- | --- |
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
| --- | --- | --- |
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

---
