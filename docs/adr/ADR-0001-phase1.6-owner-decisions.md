# ADR-0001 — Phase 1.6 owner decisions and Phase 1 closure

- **Date:** 2026-12-12
- **Status:** Accepted (project owner)
- **Context documents:** [PHASE1.6.md](../PHASE1.6.md) (report, preserved unchanged),
  [PHASE1.6_PLAN.md](../PHASE1.6_PLAN.md) (frozen plan), `bench-results/p1.6/acceptance.json`
  (historical matrix, preserved unchanged), [ACCEPTANCE_CONTRACT.md](../ACCEPTANCE_CONTRACT.md)
  (prospective contract this ADR creates), [EXTERNAL_VALIDATION_HANDOFF.md](../EXTERNAL_VALIDATION_HANDOFF.md).
- **Frozen candidate:** `87ecf72`, sha256 `ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac`.
  No production code changes after this ADR. Phase 1.7 is not opened.

## Context

Phase 1.6 closed with local core stability **FAIL** under the rule frozen before the phase:
every P0 gate and V2–V6 must pass, with V6 as historically written. V6 failed because hit lists
differ from the Phase 1.4 binary. Every difference is a reordering of equal-score hits, which
Phase 1.6 made canonical on purpose. The pinned retrieval regression B2 also failed: its p95
upper confidence bound was 1.365, against a margin of 1.10. The phase report asked the owner for
four decisions (EXTERNAL_VALIDATION_HANDOFF.md §5, as of `c5d0d2d`).

## Decisions

### D1. V6′ approved as the permanent successor of V6

V6′ replaces V6 in **future** acceptance campaigns. The Phase 1.6 V6 result stays **FAIL** in
`bench-results/p1.6/acceptance.json` and in PHASE1.6.md. It is not altered retroactively.

The approved contract requires all of the following (defined operationally in
ACCEPTANCE_CONTRACT.md §2):

1. Canonical retrieval identity across independent index builds.
2. Exact agreement between the optimized collector and the exhaustive reference collector.
3. Preservation of retrieval relevance, with documented compatibility for equal-score order.
4. Byte-exact original content and citations.
5. Physical storage within the preregistered ±0.1 % budget, plus documented per-manifest
   additions.
6. Preservation of ingest non-inferiority, compression and integrity guarantees.

**Numerical tolerance (documented as the owner requested).** Some comparisons are against a
different binary whose scorer adds BM25 term contributions in a different order (Block-Max WAND
in Phase 1.4/1.5). In those *historical cross-binary* comparisons, two scores count as equal
when `|a − b| ≤ 1e-6 × max(|a|, |b|)` (`bench/p16/v6_compare.py`). The observed differences
were 1 ULP. The tolerance is used only to classify a difference against an older binary as
"equal-score reordering" or "other". **It never applies to canonical ranking correctness.**
Clauses 1 and 2 are checked by exact equality: score bit patterns in
`crates/nmm-index/tests/determinism.rs`, and byte-identical hit captures (equal sha256) in the
V6′ campaign. Independent confirmation that 1e-6 is an adequate classification bound belongs to
future validation (EXTERNAL_VALIDATION_HANDOFF.md §5). The Phase 1.5 V5 harness keeps its own
historical rule, scores rounded to 4 decimal places. That rule is unchanged.

### D2. G-WP99, G-FRESH and G-MAINT promoted to mandatory engineering gates

From the next phase on, these three gates are required. Their thresholds and measurement
procedures are exactly those preregistered in PHASE1.6_PLAN.md §4.2, copied verbatim into
ACCEPTANCE_CONTRACT.md §3.

### D3. Canonical tie order accepted

The change in equal-score hit order is accepted as an intentional compatibility change. The
canonical ranking contract is:

1. score descending;
2. namespace ascending;
3. logical fragment hash (BLAKE3-128) ascending.

Physical document addresses, segment layout, merge history and indexing thread order must not
determine canonical ranking. Single-namespace queries apply the same rule with one namespace.
Documented in ARCHITECTURE.md §16.7 and §16.8, and in INVARIANTS.md I-R1.

### D4. B2 — EXTERNAL VALIDATION REQUIRED

B2 is not rerun in this environment. The Phase 1.6 B2 **FAIL**, its raw measurements
(`bench-results/p1.6/accept/b2/`) and risk R-23 are preserved. A separate external campaign will
evaluate the frozen candidate on dedicated infrastructure under preregistered warm-cache and
cold-cache conditions, with the original margin of 1.10. No historical observation is discarded,
and no failed repetition is rerun selectively (EXTERNAL_VALIDATION_HANDOFF.md §5).

### D5. Closure

- The Phase 1.6 report and machine-readable results stay as published.
- Candidate `87ecf72` stays frozen.
- The following are **not** executed in this environment and belong to separate validation
  environments:
  - B2 reruns;
  - V1 endurance, or any shortened soak;
  - remote S3/R2 campaigns;
  - further performance experiments.

## Consequences

| Verdict | Value | Basis |
|---|---|---|
| Historical local core stability (Phase 1.6, original rule) | **FAIL** | V6 as written; unchanged |
| Prospective local core stability (ACCEPTANCE_CONTRACT.md applied to the Phase 1.6 evidence) | **NOT GO — PENDING EXTERNAL VALIDATION (B2)** | every required gate passes under the new contract, but the pinned B2 regression is unresolved; `bench-results/p1.6/acceptance-prospective.json` |
| Remote durability | BLOCKED | no authorized bucket |
| Portability | PARTIAL | Linux only |
| Production readiness | **NO-GO** | V1, remote durability, power loss and B2 are pending external validation |

- **Risk R-24** (equal-score order changed once) becomes an accepted compatibility change: the
  order is now a contract and must not change again without a new ADR.
- **R-23** (B2 tail) stays open until the external campaign reports.
- The application of V6′ to Phase 1.6 evidence is **informative**. V6′ was preregistered before
  any Phase 1.6 measurement (PHASE1.6_PLAN.md §4.3, `e913de2`), but it was approved after its
  results were seen. It is binding only for future campaigns.

## Alternatives not chosen

- **Retroactively marking Phase 1.6 V6 as PASS.** Rejected by the owner: a historical result is
  never reclassified.
- **Rerunning B2 locally with a warm-up repetition.** Rejected by the owner: dedicated
  infrastructure and preregistered cache conditions are required, and a local rerun would select
  among observations.
