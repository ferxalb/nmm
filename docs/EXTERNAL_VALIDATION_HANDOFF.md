# External validation handoff (updated at Phase 1 closure)

> **Updated 2026-12-12 (Phase 1 closure, [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md)).**
> The closure fixed an acknowledged-write loss (D1) and two smaller defects. That replaces the
> frozen candidate, so **every external item below runs on the closure candidate**, not on
> `87ecf72`. A minimal runbook for macOS and Cloudflare R2 is in §0. The Phase 1.6 text below is
> otherwise kept, with only the binary references changed.

The items below need infrastructure, credentials or hardware that this environment does not
have. Until each one has run and passed, **production readiness stays NO-GO**
([ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md) §1). Nothing in this document is a result.

## Inputs common to every item

- **Binary:** closure candidate, the `crates/` tree of commit `e588f57` (later closure commits
  change only docs and bench scripts). Built with `cargo build --release`, rustc 1.99.0
  (`rust-toolchain.toml`), x86_64-unknown-linux-gnu. Expected sha256 when built at
  `/home/user/nmm`:
  `1f0da36638f242dd00d300932e86d419b33ce12a4412a70994ef585b43220428`. Release builds embed
  absolute paths, so a build at another path gives another hash. Record the hash you get
  together with the commit. The previous candidate `87ecf72` (`ac1ace25…12ac`) has defect D1
  (PHASE1_CLOSURE.md §0) and must not be used for new external evidence.
- **Datasets:** `bench/p12/fetch_p12.sh all 0 11` plus the extractors listed in
  `bench-results/p1.2/datasets.json`. Check every corpus with `bench/p12/dataset_manifest.py`
  against `bench-results/p1.6/datasets-verify.txt`. The `source` corpus is the exception: the
  closure could not reproduce it (PHASE1_CLOSURE_PLAN.md A3). Record its manifest hash, and use
  the same tree for both arms.
- **Behaviour that differs from Phase 1.5:** split-phase merges, the uncovered-segment
  checkpoint rule, the 1 s index batching window and the canonical tie order
  (ARCHITECTURE.md §16). Index freshness is ≤ about 1.1 s by design (G-FRESH). A search right
  after a PUT can miss the new document for up to that window.
- **Behaviour that differs from Phase 1.6 (closure, ARCHITECTURE.md §17):**
  - a PUT that fails inside a group commit is answered alone (`X-NMM-Outcome: aborted` or
    `rejected`), and the other PUTs of the group are committed;
  - writes beyond `--threads` queued jobs get 503 `rejected` with `Retry-After: 1`;
  - `Range` follows RFC 9110 (suffix ranges, 416);
  - `nmm verify` exits 2 and lists every object version with missing chunks when a store does
    not open.

## 0. Minimal external runbook (macOS and Cloudflare R2)

This is the smallest run that turns PORT and REMOTE from NOT-RUN/BLOCKED into a recorded
result. It does not replace V1, power-loss testing or B2.

**macOS (Apple silicon or x86_64), about 30 min.**

1. Install rustup. `rust-toolchain.toml` selects 1.99.0.
2. `git checkout <closure commit> && cargo build --release`. Record `shasum -a 256 target/release/nmm`
   and `uname -a`.
3. `cargo test --workspace --release 2>&1 | tee macos-tests.txt`. Expected: every test passes.
   Tests that rely on Linux-only facilities (`/proc`, `fallocate`, tmpfs) must be reported by
   name if they fail or are skipped. Do not edit them to pass.
4. `NMM_MODEL_SEEDS=1000 cargo test -p nmm-core --release --test model -- --nocapture | tail -5`.
5. Smoke test the binary:
   `NMM_STORE=/tmp/s ./target/release/nmm init && ./target/release/nmm put demo README.md && ./target/release/nmm verify`
   (verify is deep by default).
6. Report: the commit, binary hash, OS version, filesystem (APFS case-insensitive by default),
   `macos-tests.txt`, and every failure with its output.

**Cloudflare R2, about 20 min, one dedicated bucket.**

1. Create a bucket used only for this test, and an API token scoped to that bucket alone
   (Object Read & Write). Never use a production bucket.
2. Export the variables listed at the top of `crates/nmm-core/tests/s3_real.rs`:
   `NMM_S3_ENDPOINT=https://<account>.r2.cloudflarestorage.com`, `NMM_S3_BUCKET`,
   `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. Every test writes under a random
   `nmm-test-…/` prefix and deletes it afterwards. Then
   run `NMM_S3_REAL_TESTS=1 cargo test -p nmm-core --test s3_real --release -- --nocapture 2>&1 | tee r2-tests.txt`.
3. Expected: every test passes, including the conditional-create and reconcile cases. The
   ambiguous-outcome cases (P-1) must end Ok, Aborted or Indeterminate, never as a lost
   acknowledged write.
4. Optional, needs a remote-backed `serve`: §2 step 2 below (SIGKILL between merge upload and
   publication).
5. Report: the bucket region, the run time, `r2-tests.txt`, and the bucket listing after the
   run, which shows any orphan objects left behind.
6. Delete the bucket and revoke the token afterwards.

## 1. V1, 24 h endurance (DEFERRED — EXTERNAL VALIDATION REQUIRED)

Procedure, criteria and the reporting template: [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md).
Use the closure binary above in place of the Phase 1.5 one. One expectation changes: Phase 1.5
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

- **Binaries.** The closure candidate (inputs above) against the Phase 1.4 baseline `e8eeafa`. Both are
  built on the campaign host, and their hashes are recorded.
- **Store copies.** Separate copies of the same scale store for each binary, as
  `bench/p14/churn_reps.sh` requires. Build both copies before the campaign. Do not measure a
  store immediately after building it (closure finding M1, PHASE1_CLOSURE.md §0.3).
- **Reference server.** `churn_reps.sh` by default runs an extra `--reference` server after
  candidate reps only (M1). The protocol must state, before the first run, whether it uses
  `REFERENCE=cand` (the historical method) or `REFERENCE=none`/`both` (symmetric).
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
