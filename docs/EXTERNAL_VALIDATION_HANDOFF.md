# External validation handoff (Phase 1.6)

Phase 1.6 closes the local work that can be done in this environment. The items below need
infrastructure, credentials or hardware that this environment does not have. Until each one has
run and passed, **production readiness stays NO-GO** (PHASE1.6_PLAN.md §6). Nothing in this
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

## 5. Owner decisions requested (not external runs)

| Decision | Evidence |
|---|---|
| Approve or reject **V6′** (canonical logical identity and storage budget) as the successor of V6 for future phases. V6 as written FAILs and stays FAIL for Phase 1.6. | PHASE1.6.md §3, `bench-results/p1.6/accept/v6/` |
| Approve or reject the proposed gates **G-WP99, G-FRESH, G-MAINT** for future phases. | PHASE1.6_PLAN.md §4.2 |
| Decide whether a **B2 rerun** with a warm-up rep on dedicated hardware is admissible. The preregistered protocol forbade a rerun in this phase. | PHASE1.6.md §3, risk R-23 |
| Accept the **tie-order compatibility contract**: the order of equal-score hits changed once, and is now stable across builds. | ARCHITECTURE.md §16.7 |
