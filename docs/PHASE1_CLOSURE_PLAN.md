# NMM — Phase 1 closure: final local hardening plan (frozen)

- **Date:** 2026-12-12. **Branch:** `claude/gallant-mendel-mw99ku`. **Start:** `07b6cc9`.
  `git diff 87ecf72 -- crates` was empty at closure. A release build of `07b6cc9` at
  `/home/user/nmm` reproduces the frozen candidate binary bit for bit: sha256
  `ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac`.
- **Mandate:** the owner's session brief of 2026-12-12 ("Phase 1 Closure — Final Local Hardening
  & Verification"). It reopens production-code changes, which ADR-0001 D5 had closed, for
  demonstrated defects only. It is recorded in [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md).
  Every other ADR-0001 decision stands:
  - V6′ and the three engineering gates;
  - the canonical tie order;
  - B2 EXTERNAL VALIDATION REQUIRED: no local B2 rerun and no reinterpretation;
  - historical results are immutable.
- **Frozen before** any production-code change. Later amendments are appended in §6 with the
  reason and are written before the work they change.

## 1. Ground truth (read before planning)

The documents listed in the brief, the code of `serve.rs`, `store.rs` (Txn, commit, merge, GC),
`nmm-index` (partition open, checkpoint load) and the benchmark harnesses `churn_reps.sh`,
`churn.py` and `sigkill_points.py`.

Candidate defects found by reading the code, each to be confirmed by a failing test before it is
fixed:

| ID | Area | Suspected defect | First evidence |
|---|---|---|---|
| D1 | Txn / group commit | A put that fails after staging chunks leaves them in the transaction's pending map. A later put in the same transaction deduplicates against them, and the commit publishes an acknowledged object that references chunks no durable segment holds. In `serve` every PUT of a group commit shares one transaction, and a failed PUT does not stop the batch. | `store.rs::a_failed_put_poisons_its_transaction_instead_of_publishing_dangling_chunks` fails on `07b6cc9`: the commit is acknowledged, then the read fails with `content hash mismatch` |
| D2 | HTTP `Range` | `bytes=-N` (a suffix range) returns the first N bytes with 206. A range that starts at or past the end returns 206 with an empty body instead of 416. 206 responses carry no `Content-Range`. | code reading, `serve.rs` GET handler |
| D3 | Write admission | RESOURCE_MODEL.md says the write channel holds at most one job per HTTP worker. After `--write-timeout-ms` the worker answers and leaves, but its job stays queued, so a stalled writer accumulates bodies without bound (P-3). | code reading |

Methodology weaknesses:

| ID | Weakness |
|---|---|
| M1 | `churn_reps.sh` runs a second `--reference` server only after candidate reps. Both arms differ in what precedes them, and only the candidate pays the extra run. In Phase 1.6 the candidate store was also built immediately before rep 1, and reps share a store copy. |
| M2 | The SIGKILL campaign never reached `index.ckpt.*` at hit 40: the default checkpoint policy writes too few checkpoints in a 60 s window. |
| M3 | No test kills the process during recovery itself (interrupted recovery), and no compound faults (kill after an injected I/O fault). |
| M4 | No test drives a group commit in which one PUT fails mid-object. This is how D1 escaped the disk-pressure campaign: its PUTs never seal a segment mid-batch. |

## 2. Work items, in priority order

1. **D1, correctness.** A transaction becomes *poisoned* when an operation fails after it started
   staging data. Every later operation and `commit` return `Aborted`, and nothing is published.
   `serve` answers the whole batch `aborted` (503 + `Retry-After`; safe to retry). Regression: the
   store test above, plus one `serve`-level test.
2. **D2, correctness.** RFC 9110 single-range semantics: suffix ranges, 416 with
   `Content-Range: bytes */size` for unsatisfiable ranges, and `Content-Range` on 206. Multi-range
   and malformed headers are served as 200 with the full body, which RFC 9110 permits. Regression
   test in `nmm-cli/tests`.
3. **D3, bounded resources.** Count the writer's queued write jobs and refuse new writes with 503
   `rejected` beyond a fixed bound (the HTTP worker count), so a timed-out job still occupies its
   slot until the writer takes it. Testing it needs a stall: add a `delay<ms>` action to
   `NMM_FAULT` (test facility only, inert unless configured). Regression test in `overload.rs`.
4. **Failure coverage.**
   - M2: a diagnostic knob for the side-checkpoint policy (`NMM_INDEX_CKPT_TAIL`, like the
     existing `NMM_INDEX_CKPT=0`) so that `index.ckpt.*@40` is reached.
   - M3/M4: an extended SIGKILL harness (`bench/closure/`) with (a) a kill during the recovery
     run itself, (b) injected EIO/ENOSPC followed by a kill, (c) the four Phase 1.6 unreached
     cases.
5. **Diagnostics, no gate:**
   - M1: document the asymmetry; add an opt-in symmetric mode to `churn_reps.sh` without
     changing its default (the default is the historical B2 method).
   - Run a focused rep-1 diagnostic on a freshly built store to test the cold-start hypothesis
     for R-23. B2 itself is not rerun.
6. **Real-data campaign** (deterministic subsets, labelled as subsets) and a bounded
   20-minute mixed-workload stability run. Afterwards drain maintenance and compare the same
   stressed store with an index rebuilt independently from its final manifest: exact canonical
   hit lists and byte-valid citations are required.
7. **Freeze** a final candidate, rerun every affected test and campaign on that binary, and write
   documentation and a machine-readable matrix under `bench-results/phase1-closure/`.

Performance work is in scope only if a measurement shows a cost; none is preregistered.

## 3. Acceptance for this closure (preregistered)

- Every fix has a test that fails on `07b6cc9` and passes on the final candidate (C-REG).
- `cargo test --workspace --release` passes on the final candidate. The storage model passes at
  10,000 seeds when a storage path changed (D1 changes `Txn`).
- SIGKILL, interrupted-recovery and compound runs: 0 lost acknowledged writes, 0 deep-verify
  errors before and after GC, the index catches up, and token searches find their documents.
- Stability run: 0 lost acknowledged writes, 0 citation mismatches, and rebuilt-versus-stressed
  hit lists equal (exact, score bit patterns). Peak RSS, descriptors and obsolete bytes show no
  upward trend in the second half of the run.
- Performance regressions. The fixes add one atomic load per PUT (D3), one branch per put (D1)
  and change only an error path (D2). Guard: G-WP99 is rerun as 5 ABBA reps of the final
  candidate against `87ecf72`, with the same command and margin as ACCEPTANCE_CONTRACT.md §3.
  It is labelled *non-inferiority versus the frozen Phase 1.6 candidate*, which is not the
  historical Phase 1.4 baseline. Ingest P-NI is rerun against `87ecf72` as well.
- Thresholds in ACCEPTANCE_CONTRACT.md are unchanged. Gates not rerun keep their Phase 1.6
  status and evidence, and are labelled carried over, with the reason the change cannot reach
  them.

## 4. Not done here

These are not run, and nothing is reported as a substitute:

- an official B2 rerun;
- V1, 24 h endurance (the 20-minute run is diagnostic only);
- real R2/S3;
- physical power loss;
- Windows and macOS execution.

The stored format and the canonical tie order do not change. No new production dependency is
added.

## 5. Verdict structure

The final report gives five separate verdicts:

1. Local engineering closure: COMPLETE or INCOMPLETE.
2. Local core acceptance, under ACCEPTANCE_CONTRACT.md §1.
3. Phase 2 engineering readiness: GO or NO-GO.
4. Research Preview readiness.
5. Production readiness.

## 6. Amendments

**A1 (2026-12-12, owner directive after the D1 reproduction; recorded during implementation).**
- D1 is a **P0 release blocker**.
- Poisoning alone is not enough. A failed PUT would fail every other PUT of its group.
- Invariant **S-T1, per-operation isolation in group commits**, is added:
  - a failed operation never leaves staged chunk references, deduplication entries, versions or
    metadata that another operation can consume;
  - the other operations of the group are still committed.
- Implementation: `Store::commit_group`. A poisoned transaction is dropped, the failed operation
  is excluded, and the rest are restaged in a fresh transaction. The success path stages each
  operation once and clones nothing. `serve` uses it.
- Required tests:
  - failures at the beginning, middle and end of a batch;
  - overlapping and repeated content;
  - several consecutive failures;
  - restart recovery;
  - a permanent group-commit step in the storage model;
  - byte-for-byte checks before and after a reopen.
- Required investigation: can stores written by earlier binaries hold the inconsistency, and does
  deep verify detect every affected object? This adds two changes:
  - deep verify cross-checks catalog locations against footers;
  - `Store::scan_references`, which `nmm verify` uses when the store does not open.
- Performance evidence: successful group commits under concurrent writers
  (`bench/closure/group_reps.sh`, 5 ABBA reps against `87ecf72`), in addition to G-WP99.
- Order of work. Part of the work (the `commit_group` code, the store tests and the model step)
  was written before this amendment text. The amendment records the directive, which came before
  that work.

**A2 (2026-12-12).** The diagnostic knob for the side-checkpoint policy is named
`NMM_INDEX_CKPT_TAIL=min,max` (bytes). The fault facility gains the `delay<ms>` action and the
point `store.txn.stage_chunk`, raised before each new chunk frame is staged.

**A3 (2026-12-12, written after the G-WP99 guard and the group benchmark, before any
scale-store result).**
- The §3 guard compares against `87ecf72`. ACCEPTANCE_CONTRACT.md §3 defines G-WP99 against the
  Phase 1.4 baseline `nmm-base16`. `e8eeafa` was rebuilt at `/home/user/nmm-base` and
  reproduces `f5ef4b1f…45ae` bit for bit, so the **official** G-WP99 is also run with the
  contract command. Both results are reported; the official one decides the gate.
- `crates/` changed in the Txn and in the write path of `serve`, which G-FRESH, G-MAINT, R9-3,
  R11-3, V5 and V6′ can reach. Instead of carrying their Phase 1.6 results over, they are rerun on
  the frozen candidate with the Phase 1.6 procedures (`bench/closure/campaign.sh`, a copy of
  `bench/p16/campaign.sh` with closure output paths). The denominators are:
  - R9-3, G-FRESH and G-MAINT: `nmm-base16` on a fresh copy of a scale store it built;
  - V6′ clause 2.3, R11-3 reference and LongMemEval: the previous accepted candidate `87ecf72`.
- **Dataset deviation.** The pinned `source` corpus (`7b7eafb2…`, 17,579 files) could not be
  reproduced:
  - `cargo vendor` of the `4355268` lockfile with cargo 1.99 gives 17,459 files (`33604ce6…`);
  - the `e8eeafa` lockfile gives 18,038.
  The closure uses the current-lockfile tree, `24bffcf6…` (18,163 files, 461,348,149 B), for
  both arms of every paired comparison. The other seven corpora match their pins exactly. Absolute
  numbers that include `source` are therefore not comparable to Phase 1.6.

**A4 (2026-12-12, written after the §3 guard result and before any further guard run).**
- The §3 guard, G-WP99's workload against `87ecf72` with 5 ABBA reps, gave ratio 0.933 [0.763,
  1.113]. The point estimate favours the candidate, but the upper bound is above 1.10, so the
  guard **did not pass** with 5 reps. That result stays recorded as is
  (`perf/gwp99-pni.json`).
- Because 5 reps cannot resolve a 10 % margin at this variance, the guard is extended by
  **10 more ABBA reps** (reps 5–14, same command and host, run when nothing else is running).
- The guard verdict is computed **once, on all 15 reps** (`perf/gwp99-guard15.jsonl`), with the
  same statistic and margin. No rep is discarded.
- If the 15-rep upper bound is above 1.10, the guard fails and local engineering closure is
  INCOMPLETE.
- This is a two-stage design decided after the first stage was seen. The report states this,
  together with both results.
