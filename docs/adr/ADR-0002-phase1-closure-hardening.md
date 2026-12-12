# ADR-0002 — Phase 1 closure: final local hardening

- **Date:** 2026-12-12
- **Status:** Accepted. Recorded from the project owner's session brief of 2026-12-12, "NMM —
  Phase 1 Closure: Final Local Hardening & Verification".
- **Amends:** [ADR-0001](ADR-0001-phase1.6-owner-decisions.md) D5, and only D5.
- **Plan:** [PHASE1_CLOSURE_PLAN.md](../PHASE1_CLOSURE_PLAN.md).

## Context

ADR-0001 D5 froze candidate `87ecf72` and allowed no further production code changes in this
environment. The owner then asked for a final local engineering closure of Phase 1 before
Phase 2 (Research Preview preparation). The closure investigates and patches demonstrated
defects, strengthens failure coverage, and runs an efficient real-data and stability campaign.

## Decision

1. Production code may change in this closure, but only to fix a defect that a regression test
   demonstrates, or to make an optimization that comparative evidence supports. The storage
   format, the canonical tie order (ADR-0001 D3) and the single-executable design do not change.
   No new production dependency is added without demonstrated necessity.
2. The closure ends with a new frozen candidate. It replaces `87ecf72` as the binary that
   external validation uses. Gates that a change can reach are rerun on the new candidate. Gates
   it cannot reach are carried over with that reason stated.
3. ADR-0001 D1–D4 are unchanged:
   - V6′ and G-WP99, G-FRESH and G-MAINT are binding;
   - B2 stays EXTERNAL VALIDATION REQUIRED, with no local rerun and no reinterpretation;
   - historical results, including the Phase 1.6 V6 and B2 FAILs, are never reclassified.
4. Still not run here: V1 (or any substitute for it), real R2/S3 campaigns, physical power loss,
   and unsupported platforms. The bounded stability run of this closure is diagnostic evidence.
   It is not V1.

## Consequences

The external validation handoff names the new candidate's commit and sha256
([EXTERNAL_VALIDATION_HANDOFF.md](../EXTERNAL_VALIDATION_HANDOFF.md)). The external B2 campaign
evaluates the new candidate against the Phase 1.4 baseline. Its protocol constraints are
unchanged.
