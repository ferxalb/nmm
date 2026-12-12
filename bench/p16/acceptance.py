#!/usr/bin/env python3
"""Write bench-results/p1.6/acceptance.json: the Phase 1.6 acceptance matrix (gates frozen in
docs/PHASE1.6_PLAN.md at e913de2 before any production change), the four verdicts and the risk
register. Status values: PASS, FAIL, BLOCKED, NOT-RUN, PARTIAL, DEFERRED (to external validation).
A FAIL is never reclassified. Historical gates keep their Phase 1.5 wording; the proposed gates
(G-WP99, G-FRESH, G-MAINT, V6') are reported separately and V6' never replaces V6.

Local core stability is GO only if every P0 gate and V2, V3, V4, V5, V6 (as historically written)
PASS (plan §6). Proposed gates are informative for the verdict until the owner approves them.

Candidates: performance gates were measured on dea6414 (nmm-cand, sha256 dd36aa8b...9c6e). The
final candidate is 87ecf72 (nmm-cand2, sha256 ac1ace25...12ac), which differs from dea6414 only
in serve::run lowering small_bytes when --merge-max-input-bytes < 2 x small_bytes (a correctness
fix found by the disk-pressure campaign). Gates whose code path that change reaches were rerun
on 87ecf72: disk pressure, overload tests, workspace tests, R9-2.

Usage: acceptance.py [OUT]   (default bench-results/p1.6/acceptance.json)"""
import json, os, sys

A = "bench-results/p1.6/accept/"

GATES = [
    # id, tier, status, summary, evidence
    ("R5-1", "P0", "PASS", "same-instance commit after an error at each publication boundary passes on 87ecf72 (crates/nmm-core/tests/reconcile.rs in the workspace suite)", A + "workspace-tests-cand2-names.txt"),
    ("R5-2", "P0", "PASS", "Ok / Aborted / Indeterminate outcome tests (local and remote emulation) pass on 87ecf72", A + "workspace-tests-cand2-names.txt"),
    ("R5-3", "P0", "PASS", "store model, 10,000 seeds with fault injection and no reopen after a failed commit: 0 failures (2,724 s)", A + "model-10000.txt"),
    ("R9-1", "P0", "PASS", "same 10,000-seed model with merges (6,289 published, 3,851 of them split-phase groups published after concurrent commits, 947 stale groups dropped), pins, snapshots, GC at grace 0 incl. 2,105 fault-stopped GC runs: 0 failures", A + "model-10000.txt"),
    ("R9-2", "P0", None, "R9-2", A + "r9/bounded-cand2.json"),
    ("R9-3", "P0", "PASS", "primary (M1 mix, 5 ABBA reps, 300 s at 600 req/s, 2 % PUTs, scale store): write_bytes per acknowledged PUT, ratio of means 0.1492 [0.1402, 0.1570] vs threshold <= 0.20 (cand 31.3-38.2 KB vs base 220-236 KB per PUT); drained validity check (load + drain bytes) 0.1493 [0.1402, 0.1571], PASS", A + "r9-3.jsonl, " + A + "r9-3-pni.json, " + A + "r9-3-drained-pni.json"),
    ("R9-4", "P0", "PASS", "= V3 (rerun on 87ecf72)", A + "disk/"),
    ("R11-1", "P0", "PASS", "connection-cap test passes on 87ecf72 (overload.rs, 10/10)", A + "workspace-tests-cand2-names.txt, " + A + "overload-tests.txt"),
    ("R11-2", "P0", "PASS", "descriptor-exhaustion test passes on 87ecf72 (overload.rs)", A + "workspace-tests-cand2-names.txt"),
    ("R11-3", "P0", "PASS", "candidate dea6414, capacity 1,703.4 req/s: every offered request accounted for in all phases; at 200 %: 49,734 x 503, all with Retry-After; recovery criterion met (steady-state search p99 15.23 ms, no late seconds). Baseline e8eeafa on the same host: capacity 1,555.5 req/s, PASS", A + "r11/cand-verdict.json, " + A + "r11/base-verdict.json"),
    ("R11-4", "P0", "PASS", "every resource bounded and listed with a test; Phase 1.6 rows added (merge preparation, disk reservation, slot table, index batch window, catch-up trigger)", "docs/RESOURCE_MODEL.md"),
    ("R12-1", "P0", "PASS", "unchanged from Phase 1.5: Cargo.lock and Cargo.toml files are unchanged since 7652be7, so the crossbeam-epoch analysis applies to the same version", "docs/CONCURRENCY.md §7"),
    ("R12-2", "P0", "PASS", "unchanged from Phase 1.5 (same dependency versions; oneshot classification stands)", "docs/CONCURRENCY.md §7"),
    ("C-REG", "P0", "PASS", "every defect confirmed in Phase 1.6 has a test failing before and passing after: cross-build tie order (determinism.rs; the legacy collector differs between builds in 10 cases), planner first-group exception (maintenance.rs bound test), small merge budget refused at start (overload.rs a_small_merge_budget_starts_and_merges_within_it; fails on dea6414), reservation counted against the store budget (overload.rs writes_refused..., caught before the freeze)", "docs/REGRESSIONS.md §Phase 1.6, " + A + "small-budget-on-dea6414.txt"),
    ("V1", "V", "DEFERRED", "DEFERRED - EXTERNAL VALIDATION REQUIRED: no 24 h run and no shortened substitute in this environment", "docs/V1_ENDURANCE_HANDOFF.md, docs/EXTERNAL_VALIDATION_HANDOFF.md"),
    ("V2", "V", "PASS", "SIGKILL at instrumented commit, reconcile, merge, GC and index points on dea6414 (the 87ecf72 change is in serve start-up option handling, before any instrumented point), hits 1/3/40, grace 6 s: 53 of 57 point/hit pairs reached (unreached: index.ckpt.create/before_sync/before_rename/after_rename @40); 0 lost acknowledged writes, 0 verify errors, 0 missing searches, 28 ambiguous writes found durable, index caught up", A + "crash/sigkill.json"),
    ("V3", "V", "PASS", "rerun on 87ecf72: 9/9 runs (real ENOSPC on a 40 MiB tmpfs: 436 acked, 1,104 refused and absent; 8 injected EIO/ENOSPC faults), 0 lost, 0 partial, 0 unexplained, verify clean before and after gc, recovery 40/40", A + "disk/enospc-real.json, " + A + "disk/faults.jsonl"),
    ("V4", "V", "PASS", "= R11-3 (recovery criterion)", A + "r11/"),
    ("V5", "V", "PASS", "dea6414, 120 s, 4 writers + 4 searchers, merges (2,425), GC and checkpoints: 0 of 280 hit lists differ from a fresh rebuild after quiescence; 80,161 citations byte-exact; 0 of 200 acked tokens missing; verify OK; 0 maintenance errors. Phase 1.5 failure (71/280) attributed to tie order: diagnosis on nmm-final 73/280 differences, all equal-score reorderings (rebuild vs rebuild 71), 0/280 with the canonical collector", A + "v5.json, bench-results/p1.6/diag/d1-v5-final.json, bench-results/p1.6/diag/d2-v5-canonical.json"),
    ("V6", "V", "FAIL", "historical criterion: hit lists differ from the baseline binary on the same store (base store: 624 identical / 576 differ, all equal-score reorderings; cand store: 639 / 561); stored bytes not identical (segment bytes within the baseline's own run-to-run spread, manifests +41 B each from the operation id; LongMemEval store +1,875 B); citations byte-exact (2,914/2,914); compression 6.19x identical; LongMemEval recall identical; ingest P-NI PASS 1.0475 [0.9225, 1.0608]", A + "v6/, " + A + "ingest-pni.json"),
    ("V7", "V", "NOT-RUN", "10M fragments and competitive engines not run (host and session time); LongMemEval run as part of V6", "docs/PHASE1.6.md"),
    ("REMOTE", "infra", "BLOCKED", "real R2/S3: no authorized credentials or bucket", "docs/EXTERNAL_VALIDATION_HANDOFF.md"),
    ("PORT", "infra", "NOT-RUN", "Windows and macOS hosts unavailable; no platform code changed in Phase 1.6", "docs/PORTABILITY.md"),
    # Proposed gates (preregistered in PHASE1.6_PLAN.md §4.2/§4.3; owner approval pending)
    ("G-WP99", "proposed", "PASS", "sequential 4 KiB PUT p99 vs e8eeafa, ratio of medians 0.7436 [0.6426, 1.0169], upper bound <= 1.10 (Phase 1.5 measured x2.00)", A + "gwp99.jsonl, " + A + "gwp99-pni.json"),
    ("G-FRESH", "proposed", "PASS", "M1 mix, all 5 candidate reps: indexing freshness p99 <= 1.101 s (threshold 3.0 s), max 1.131 s (threshold 10 s)", A + "r9-3.jsonl"),
    ("G-MAINT", "proposed", "PASS", "every R9-3 candidate run: longest interval with eligible merge work and no publish 3.5 s (threshold 60 s); after drain: index lag 0, GC deferred 0, merge debt 0", A + "r9-3.jsonl"),
    ("V6'", "proposed", "PASS", "(i) candidate hit lists equal the reference collector 1,200/1,200 on both stores and are identical across two independent builds (hash fa553deb); every difference vs the baseline is an equal-score reordering (0 other); the baseline's own two builds differ in 455 lists; (ii) stored bytes within +-0.1 % of the baseline", A + "v6/compare-*.json, " + A + "ingest.jsonl"),
    ("B2", "regression", "FAIL", "pinned retrieval regression (bench/p14/churn_reps.sh), 5 ABBA reps: p95 ratio of medians 0.9734 [0.8373, 1.3652], upper bound > 1.10; p50 1.0117 [0.8953, 1.1976]; p99 0.9183 [0.8269, 1.3398]; the width comes from candidate rep 1 (p95 13.3 ms vs 8.7-10.0 ms in reps 2-5); cold page cache of the freshly built store is an untested hypothesis; not rerun (protocol §5.4)", A + "b2/b2.jsonl, " + A + "b2/pni.txt"),
    ("INGEST", "regression", "PASS", "ingest wall time P-NI 1.0475 [0.9225, 1.0608], upper bound <= 1.10", A + "ingest.jsonl, " + A + "ingest-pni.json"),
    ("LME", "regression", "PASS", "LongMemEval: every recall and evidence-coverage field identical to the baseline; citations 2,914/2,914 byte-exact; only mean tokens delivered at the 8,192-token budget differs (8,165.20 vs 8,165.15, tie order at the budget edge)", A + "v6/lme-base.json, " + A + "v6/lme-cand.json"),
]

RISKS = [
    ("R-15", "crossbeam-epoch 0.9.21: Stacked Borrows violation (fixed on main only) and unreleased ordering fixes", "low", "medium", "update to 0.9.22 when published; rerun bench/p15/r12/run.sh"),
    ("R-16", "inline merges on the writer thread (Phase 1.5)", "resolved", "-", "Phase 1.6 split-phase merges: writer max pause 3.7 ms in the b1 arm; G-WP99 PASS; R11-3 PASS"),
    ("R-17", "obsolete storage is bounded by grace x write rate, not by a fixed size", "medium", "low", "--max-store-bytes, a shorter --gc-grace-secs"),
    ("R-18", "remote durability unvalidated (no R2/S3 run)", "high", "high", "run s3_real with NMM_S3_REAL_TESTS=1 against a dedicated bucket (docs/EXTERNAL_VALIDATION_HANDOFF.md)"),
    ("R-19", "power-loss durability not tested (SIGKILL and simulated loss only)", "medium", "high", "physical power-cut testing on target hardware"),
    ("R-20", "hit lists depend on how the index was built (Phase 1.5)", "resolved", "-", "canonical collector (score desc, fragment hash asc); determinism.rs and V6'(i)"),
    ("R-21", "checkpoint ignored after merges ('not a prefix of the manifest')", "resolved", "-", "longest-valid-prefix checkpoint load and the uncovered-segment checkpoint rule (ARCHITECTURE.md §16.5)"),
    ("R-22", "V1 24 h endurance not run", "n/a", "high", "external run per docs/V1_ENDURANCE_HANDOFF.md"),
    ("R-23", "B2 retrieval tail: one candidate rep at p95 13.3 ms makes the non-inferiority CI exceed 1.10; cause not established", "medium", "medium", "rerun B2 with an explicit warm-up rep on dedicated hardware; owner decides whether a rerun is admissible"),
    ("R-24", "hit order changes for equal scores relative to Phase 1.4/1.5 (compatibility contract in ARCHITECTURE.md §16.7)", "certain", "low", "owner approval of V6'; clients must not depend on the order of equal-score hits"),
    ("R-25", "/proc write_bytes after C2/C4 is dominated by filesystem metadata from file churn (strace: about 10 KB/PUT payload vs 48 KB/PUT write_bytes); further reduction needs fewer files, i.e. a format change", "n/a", "low", "out of scope for Phase 1.6; Phase 2 candidate"),
    ("R-P1", "search on a namespace with no visible fragment widens to exhaustion (from Phase 1.4)", "medium", "low", "open"),
]


def r9_2():
    path = A + "r9/bounded-cand2.json"
    try:
        d = json.load(open(path))
    except Exception:
        return "NOT-RUN", "not rerun in Phase 1.6 (run failed or missing)"
    s = ("rerun on 87ecf72: %.0f s at %.0f PUT/s, 4 KiB, grace %.0f s: obsolete bytes max %.1f MB vs bound %.1f MB after equilibrium; "
         "growth attributable to live data: %s; no upward trend: %s; %d PUTs, %d errors"
         % (d["duration_s"], d["rate"], d["grace_s"], d["obsolete_max"] / 1e6, d["obsolete_bound"] / 1e6,
            d["growth_attributable_to_live"], d["no_upward_trend"], d["puts_ok"], d["puts_err"]))
    return ("PASS" if d["pass"] else "FAIL"), s


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "bench-results/p1.6/acceptance.json"
    gates = [dict(zip(("id", "tier", "status", "summary", "evidence"), g)) for g in GATES]
    for g in gates:
        if g["id"] == "R9-2":
            g["status"], g["summary"] = r9_2()
    req = {g["id"]: g["status"] for g in gates if g["tier"] == "P0" or g["id"] in ("V2", "V3", "V4", "V5", "V6")}
    fails = [k for k, v in req.items() if v == "FAIL"]
    not_pass = [k for k, v in req.items() if v != "PASS"]
    proposed = {g["id"]: g["status"] for g in gates if g["tier"] == "proposed"}
    verdicts = {
        "local_core_stability": "GO" if not not_pass else ("FAIL" if fails else "NO-GO"),
        "local_core_stability_failing": fails,
        "pinned_regressions_failing": [g["id"] for g in gates if g["tier"] == "regression" and g["status"] == "FAIL"],
        "owner_decisions": "V6' approval, proposed gates, admissibility of a B2 rerun: docs/EXTERNAL_VALIDATION_HANDOFF.md §5",
        "remote_durability": "BLOCKED",
        "portability": "PARTIAL",
        "production_readiness": "NO-GO",
    }
    json.dump({"phase": "1.6", "baseline": "e8eeafa (Phase 1.4); Phase 1.5 candidate 90e446c",
               "measured_candidate": {"commit": "dea6414", "sha256": "dd36aa8b66bb3d30d6581a167083e34a2b2c9547f0668674588bee178bb99c6e"},
               "final_candidate": {"commit": "87ecf72", "sha256": "ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac"},
               "gates": gates, "required_for_go": sorted(req), "proposed": proposed, "verdicts": verdicts,
               "risks": [dict(zip(("id", "risk", "likelihood", "impact", "mitigation"), r)) for r in RISKS]},
              open(out, "w"), indent=1)
    print(json.dumps(verdicts))


if __name__ == "__main__":
    main()
