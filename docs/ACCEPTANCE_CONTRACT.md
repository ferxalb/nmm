# NMM — Prospective acceptance contract (from Phase 1.7 on)

- **Established by:** [ADR-0001](adr/ADR-0001-phase1.6-owner-decisions.md), dated 2026-12-12, with owner approval.
- **Applies to:** every acceptance campaign after Phase 1.6.
- **Historical results unchanged:** Phase 1.6 and earlier results are not re-graded under this contract. In particular, the Phase 1.6 V6 FAIL and B2 FAIL stand (`bench-results/p1.6/acceptance.json`).

A future phase may add gates in its own plan, frozen before measurement. It may not weaken this contract without a new ADR. Thresholds are never changed after a result is seen.

## 1. Verdict rule

Local core stability is **GO** only if all of the following hold:

1. every P0 gate passes;
2. V2, V3, V4, V5 and **V6′** pass;
3. the mandatory engineering gates **G-WP99, G-FRESH and G-MAINT** pass;
4. no pinned regression gate (B2, ingest, LongMemEval) is FAIL or pending.

A gate marked EXTERNAL VALIDATION REQUIRED is pending, not passing.

Remote durability, portability and production readiness are separate verdicts. Production readiness is **NO-GO** while any required external validation is outstanding. Those validations are V1 (24 h endurance), real R2/S3, power loss and any externally assigned gate such as B2.

Status values are PASS, FAIL, BLOCKED, NOT-RUN, PARTIAL, DEFERRED and EXTERNAL VALIDATION REQUIRED. A FAIL is never reclassified.

## 2. V6′ — canonical logical identity and storage budget (replaces V6)

All clauses must hold on the frozen candidate.

| Clause | Criterion | Measurement (as in Phase 1.6) |
|---|---|---|
| 2.1 Canonical identity across builds | Hit lists, compared as score bit patterns and fragment identity, are **identical** across at least two independent fresh index builds of the same input that differ in transaction batching and indexing thread count. They are also identical on stores built by different binaries from the same input. | `crates/nmm-index/tests/determinism.rs` (3 builds × 380 cases, exact). `bench/p16/v6_hits.py` captures on both stores must have equal sha256. |
| 2.2 Optimized = reference | The default collector's hit lists **equal** those of `collector=reference` (exhaustive, canonical sort) on every pinned workload, with no tolerance. | `determinism.rs`. `v6_hits.py` with `collector=reference`, capture sha256 equal. |
| 2.3 Relevance and equal-score compatibility | Recall and evidence coverage on LongMemEval are equal to the previous accepted candidate. Against the previous accepted binary, every hit-list difference is an equal-score reordering, with 0 "other" differences. The equal-score order follows §4. | `bench/p16/v6_compare.py` (classes identical / tie_only / other). LongMemEval report. |
| 2.4 Content and citations | Original content and every citation are byte-exact. | LongMemEval citation check (2,914 in Phase 1.6). V5 citation check. |
| 2.5 Storage budget | Physical stored bytes are within **±0.1 %** of the previous accepted candidate on the ingest workload. Per-manifest additions are documented separately (for example, +41 B per manifest for the operation id since Phase 1.5). | `bench/p15/ingest_reps.sh` segment and manifest bytes. |
| 2.6 Ingest, compression, integrity | Ingest wall-time P-NI holds (upper 95 % CI ≤ 1.10). The compression ratio is unchanged. Deep `nmm verify` is clean. | `ingest_reps.sh` plus `bench/p15/pni.py … total_wall_s --stat median --margin-upper 1.10`. |

**Score tolerance (clause 2.3 only).** When hit lists are compared against an *older binary* whose scorer sums BM25 terms in a different order, two scores are equal if `|a − b| ≤ 1e-6 × max(|a|, |b|)`. The tolerance is used only to classify a difference as an equal-score reordering or as another kind. It is never used for clauses 2.1 or 2.2, which require exact equality. Independent confirmation of the bound belongs to future validation.

## 3. Mandatory engineering gates

The thresholds and procedures below are copied verbatim from PHASE1.6_PLAN.md §4.2 and are unchanged.

| ID | Criterion | Measurement |
|---|---|---|
| G-WP99 | Write p99 non-inferiority versus the Phase 1.4 baseline: sequential 4 KiB PUT p99, ratio of medians over reps, **upper 95 % CI ≤ 1.10** | `bench/p15/r9_reps.sh nmm-base16 CAND … 5 6000 4096 12` (the Phase 1.5 secondary workload, which measured ×2.00), `pni.py … lat_p99_ms --stat median --margin-upper 1.10` |
| G-FRESH | Bounded indexing freshness under the M1 mix: for every store seq, the time from its first observation (`nmm_store_seq` ≥ s) to `nmm_index_seq` ≥ s, sampled every 100 ms: **p99 ≤ 3.0 s and max ≤ 10 s** over all 5 candidate reps | metrics poller added to the R9-3 runs (observation only) |
| G-MAINT | Sustained maintenance progress: in every R9-3 candidate run, (a) during load, no interval longer than 60 s in which the planner reports eligible work and no merge publishes; (b) after the drain (≤ 120 s), index lag 0, GC deferred 0, and live segments ≤ the planner's bound | debt metrics, same poller |

In Phase 1.6 the R9-3 runs used the harness `bench/p16/r9_abba.sh` → `bench/p16/mix_run.py`, which provides the poller and the drain.

## 4. Canonical ranking contract

Hits are ordered by:

1. **score descending**;
2. **namespace ascending**;
3. **logical fragment hash (BLAKE3-128) ascending**.

The following must not influence the canonical order:

- physical document addresses (Tantivy doc ids);
- segment layout;
- commit batching;
- merge history;
- indexing thread count and order;
- the order in which namespaces are listed in a query.

Scores are those of the exhaustive scorer. Pruning (Block-Max WAND) may only skip documents that provably cannot reach the boundary. Specification: `collector=reference`. Implementation: `crates/nmm-index/src/rank.rs`. Background: ARCHITECTURE.md §16.7–16.8 and INVARIANTS.md I-R1.

Changing this order is a compatibility change that requires a new ADR.

## 5. Historical gates carried forward unchanged

The following keep their original criteria:

- R5-1..3, R9-1, R9-2, R9-3 (≤ 0.20 on the M1 workload), R9-4/V3;
- R11-1..4 (R11-3 = V4);
- R12-1, R12-2, C-REG;
- V1, V2, V5, V7;
- the pinned regressions B2 and ingest. Both use the P-NI margin 1.10 on the upper 95 % bootstrap bound: B2 for churn p95, ingest for wall time.

Diagnostics run first and are short. Final candidates use 5 alternating reps. CPU-heavy correctness campaigns never run concurrently with performance measurements.
