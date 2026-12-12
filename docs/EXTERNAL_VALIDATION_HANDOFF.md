# External validation handoff (Phase 1.6)

Phase 1.6 closes the local work that can be done in this environment. The items below need
infrastructure, credentials or hardware that this environment does not have. Until each one has
run and passed, **production readiness stays NO-GO** (PHASE1.6_PLAN.md §6;
[ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md) §1). Nothing in this
document is a result.

## Inputs common to every item

- **Binary:** final candidate `87ecf72`, `cargo build --release` with rustc 1.99.0
  (`rust-toolchain.toml`), x86_64-unknown-linux-gnu. Expected sha256 on the Phase 1.6 host:
  `ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac`. Release builds embed
  absolute paths, so a build at a different path gives a different hash (Phase 1.6 found that
  the Phase 1.5 baseline hash did not reproduce for this reason). Build at `/home/user/nmm`, or
  record the hash you get together with the commit.
- **Datasets:** `bench/fetch-datasets.sh`, then check them against
  `bench-results/p1.5/datasets-verify.txt` (Phase 1.6 found 8/8 equal).
- **Behaviour that differs from Phase 1.5:** split-phase merges, the uncovered-segment
  checkpoint rule, the 1 s index batching window and the canonical tie order
  (ARCHITECTURE.md §16). Index freshness is ≤ about 1.1 s by design (G-FRESH). A search right
  after a PUT can miss the new document for up to that window.

## 1. V1, 24 h endurance (DEFERRED — EXTERNAL VALIDATION REQUIRED)

Procedure, criteria and the reporting template: [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md).
Use the Phase 1.6 binary above in place of the Phase 1.5 one. One expectation changes: Phase 1.5
expected V5 hit-list differences after the soak (71/280). On the Phase 1.6 candidate V5 measured
**0/280** (`bench-results/p1.6/accept/v5.json`). Any difference after the soak is therefore
**unexplained** unless it is diagnosed. Run `bench/p16/v5_diag.py`, which classifies each
difference; a tie-only difference is still a defect in Phase 1.6.

A run shorter than 24 h is not V1 evidence.

## 2. Remote durability (BLOCKED)

1. `NMM_S3_REAL_TESTS=1 cargo test -p nmm-core --test s3_real --release`. Run it once against
   a dedicated R2 bucket and once against a dedicated S3 bucket, with credentials scoped to that
   bucket. Setup instructions are in `crates/nmm-core/tests/s3_real.rs`.
2. Split-phase merges upload their outputs before publication (`store.merge.before_upload`,
   `before_manifest`). Check that a SIGKILL between upload and publication leaves only orphan
   segments that GC removes after the grace period. To do this, run `bench/p15/sigkill_points.py`
   against a remote-backed store at those points.
3. R-5 reconciliation against a real backend: lost responses and late-landing creates. The
   emulator covers these cases (`s3_emulated.rs`); a real backend has not been tested.

## 3. Power-loss durability (untested)

Repeat the write pattern of `bench/p15/sigkill_points.py` with **physical power cuts** on the
target storage. After each cut, check that:

- every acknowledged write reads back byte-exact;
- `nmm verify` (deep) is clean before and after `nmm gc`;
- the index catches up.

SIGKILL keeps the page cache, so it is not evidence of power-loss durability. Phase 1.6 did not
remove or defer any fsync (ARCHITECTURE.md §16.6: C2 batches index commits, and each commit
still runs side-log-before-commit with its fsyncs).

## 4. Portability (PARTIAL)

Run `cargo test --workspace --release` on Windows and macOS. Phase 1.6 changed no platform code.

## 5. B2 retrieval regression (EXTERNAL VALIDATION REQUIRED, ADR-0001 D4)

**Local result, preserved:** FAIL. p95 ratio of medians 0.9734 [0.8373, 1.3652]; the upper bound
is above the 1.10 margin (`bench-results/p1.6/accept/b2/`, risk R-23). Do not discard any of these
observations. Do not rerun individual repetitions.

The external campaign must freeze its protocol before its first measurement, and must follow
these constraints:

- **Binaries.** Frozen candidate `87ecf72` against the Phase 1.4 baseline `e8eeafa`. Both are
  built on the campaign host, and their hashes are recorded.
- **Store copies.** Separate copies of the same scale store for each binary, as
  `bench/p14/churn_reps.sh` requires.
- **Two preregistered conditions, each reported:**
  - **warm cache**: `churn_reps.sh` without `DROP_CACHES`. This is the Phase 1.3–1.6 method.
    Whether a warm-up run that is not counted precedes the measured reps must be stated in the
    protocol before the first run. If there is one, it applies identically to both binaries.
  - **cold cache**: `DROP_CACHES=1`, which drops the page cache before every run.
- **Repetitions.** 5 or more alternating base/candidate reps per condition. The count is fixed
  in advance, and every rep is reported.
- **Statistic.** `bench/p15/pni.py b2.jsonl p95 --stat median --margin-upper 1.10`: ratio of
  medians with a bootstrap 95 % CI (10,000 resamples, fixed seed). The verdict compares the
  upper bound with **1.10**. p50 and p99 are reported too.
- **Combined result.** B2 passes only if the protocol's preregistered primary condition passes.
  The protocol must name the primary condition before the first run. The other condition is
  reported, not discarded. A failure in either condition is recorded with its numbers.
- **Host.** Dedicated, with no other load, and with CPU and storage described. Record the cgroup
  peak memory and RSS, as `churn_reps.sh` does.

## 6. Owner decisions (recorded 2026-12-12, ADR-0001)

| Decision | Outcome | Where |
|---|---|---|
| **V6′** as the successor of V6 | **APPROVED** for future campaigns. The Phase 1.6 V6 FAIL is preserved | [ADR-0001](adr/ADR-0001-phase1.6-owner-decisions.md) D1; [ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md) §2 |
| **G-WP99, G-FRESH, G-MAINT** | **APPROVED** as mandatory engineering gates, with thresholds unchanged | ADR-0001 D2; ACCEPTANCE_CONTRACT.md §3 |
| **Canonical tie order** (score desc, namespace asc, fragment hash asc) | **APPROVED** | ADR-0001 D3; ARCHITECTURE.md §16.8 |
| **B2** | **EXTERNAL VALIDATION REQUIRED**. No local rerun; margin 1.10 | ADR-0001 D4; §5 above |

**Open for future validation.** Independent confirmation of the 1e-6 relative score tolerance.
That tolerance is used only to classify differences against older binaries in V6′ clause 2.3.
It never applies to canonical correctness.

**Current verdicts:**

- historical local core stability: **FAIL**, under the original rule;
- prospective local core stability: **NOT GO — PENDING EXTERNAL VALIDATION (B2)**
  (`bench-results/p1.6/acceptance-prospective.json`);
- production readiness: **NO-GO**.
