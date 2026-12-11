#!/usr/bin/env python3
"""Write bench-results/p1.5/acceptance.json: the Phase 1.5 acceptance matrix (gates frozen in
docs/PHASE1.5_PLAN.md before any production change, amendment M1), the four verdicts and the
risk register. Status values: PASS, FAIL, BLOCKED, NOT-RUN, PARTIAL, DEFERRED (to external validation). A FAIL is never
reclassified. The core-consolidation GO requires every P0 gate and V2, V3, V4, V5, V6 to PASS.

Usage: acceptance.py [OUT]   (default bench-results/p1.5/acceptance.json)"""
import json, sys

GATES = [
    # id, tier, status, summary, evidence
    ("R5-1", "P0", "PASS", "same-instance commit after an error at each publication boundary, no reopen; fails on e8eeafa ('manifest 2 already exists'), passes after; outcome matches a fresh open", "crates/nmm-core/tests/reconcile.rs; r5-regression-on-baseline.txt"),
    ("R5-2", "P0", "PASS", "Ok / Aborted / Indeterminate only; local backend and remote emulation incl. lost response, create landing after give-up, competitor, unreachable", "crates/nmm-core/tests/reconcile.rs, s3_emulated.rs"),
    ("R5-3", "P0", "PASS", "store model 10,000 seeds with fault injection and no reopen after a failed commit, 0 failures (on e7cc51a and again on d4bc066)", "model/gate-e7cc51a.txt, model/gate-d4bc066.txt"),
    ("R9-1", "P0", "PASS", "model with merges (11,398 published), pins, snapshots and GC at grace 0 incl. 2,081 fault-stopped GC runs; 10,000 seeds, 0 failures; faults at every merge I/O boundary converge", "model/gate-d4bc066.txt"),
    ("R9-2", "P0", "PASS", "480 s at 100 PUT/s, grace 30 s: obsolete bytes max 49.5 MB vs configuration bound 105.3 MB after equilibrium; total growth attributable to live data within 10 %; no upward trend; 48,092 PUTs, 0 errors", "r9/bounded.json"),
    ("R9-3", "P0", "FAIL", "primary (M1): 5 ABBA reps, 300 s at 600 req/s, 2 % PUTs on the scale store: write_bytes per acknowledged PUT ratio 0.789 [0.744, 0.865] vs threshold <= 0.2. H2 refuted for this mix: manifests are about 50 MB of about 630 MB written (modelled), the rest mostly per-commit index updates, which Phase 1.5 did not change. Secondary (not a gate): sequential 4 KiB PUTs into an empty store 0.106 [0.106, 0.107], with p99 PUT latency x2.00 [1.85, 2.12]", "r9/mix.jsonl, r9/mix-pni.json, r9/mix-raw/, r9/sustained.jsonl"),
    ("R9-4", "P0", "PASS", "(a) 507 below the reserve / above the budget, accepted again after GC (tests); (b) real ENOSPC on a 40 MiB tmpfs and EIO/ENOSPC at commit fsync, segment upload, publication, merge and GC in a live server: 9/9 runs 0 lost acknowledged writes, 0 partial, every failure explicit, verify clean before/after gc, writes recover; (c) SIGKILL during GC and merge: see V2", "disk/enospc-real.json, disk/faults.jsonl, crates/nmm-cli/tests/overload.rs"),
    ("R11-1", "P0", "PASS", "connections beyond --max-connections get 503 + Retry-After + X-NMM-Outcome and are counted", "overload.rs::connections_beyond_the_cap_get_503_with_retry_after_and_are_counted"),
    ("R11-2", "P0", "PASS", "descriptor exhaustion does not stop the server; fails on e8eeafa (accept error) and, at fd limits 63/64, 4/4 without patch 3 (socket split)", "r11-emfile-on-baseline.txt, r11-clone-emfile-before-fix.txt"),
    ("R11-3", "P0", "FAIL", "nmm-final (capacity 1,224.7 req/s): every offered request accounted for in all phases; at 200 %: 35,919 x 503 all with Retry-After (35,843 queue + 76 connection cap), 147 client connection errors = 147 server sheds, goodput 1.013 of capacity. Recovery FAILS: at 50 % after overload, 7 seconds after the 10th have p99 > 2 x steady (20.5 ms), up to 100.7 ms, matching 12 commit-count merges in the 30 s phase (same on nmm-cand4). Baseline passes recovery. At 100 % the candidate already sheds 2,766 (baseline 38)", "r11/final/, r11/cand/, r11/base/"),
    ("R11-4", "P0", "PASS", "connections, queued requests, bodies, idle connections, queueing time, write wait, GC and merge work each bounded and listed with a test", "docs/RESOURCE_MODEL.md §6"),
    ("R12-1", "P0", "PASS", "crossbeam-epoch 0.9.21 Stacked Borrows report reproduced in 25 lines; passes Tree Borrows; fixed on upstream main (02fb08a6), not on v0.8-next; cfg(miri) divergences D1-D3 listed, the verify_body divergence removed", "r12/, docs/CONCURRENCY.md §7"),
    ("R12-2", "P0", "PASS", "oneshot 0.1.13 TSan reports reproduced (7) and minimized; fence-to-acquire-load substitution gives 0 reports; Miri data-race detector clean on 32 seeds; classified as TSan fence-modelling false positive with that evidence", "r12/oneshot-*.txt"),
    ("C-REG", "P0", "PASS", "every confirmed defect has a test failing before and passing after: R-5, refresh race, EMFILE accept, EMFILE socket split, eprintln on full stderr", "docs/REGRESSIONS.md §Phase 1.5"),
    ("V1", "V", "DEFERRED", "DEFERRED - EXTERNAL VALIDATION REQUIRED: the 24 h endurance run is executed separately on dedicated, controlled infrastructure (scope amendment M2); no abbreviated soak was run or counted", "docs/V1_ENDURANCE_HANDOFF.md, bench/p15/soak.py"),
    ("V2", "V", "PASS", "SIGKILL at instrumented commit, reconcile, merge, GC and index points on nmm-final (32671442), hits 1/3/40, grace 6 s: 49 of 57 point/hit pairs reached; 0 lost acknowledged writes, 0 verify errors before and after gc, index caught up, 0 missing searches, 17 ambiguous writes found durable. Not reached in the 60 s window: index.ckpt.before_rename@1/40, after_rename@1/3/40, before_sync@3/40, create@40 (also unreached on e7cc51a, 44 of 51)", "crash/sigkill-final.json, crash/sigkill.json"),
    ("V3", "V", "PASS", "= R9-4; rerun on nmm-final: 9/9 (real ENOSPC 326 x 200, 1,174 x 507 aborted; 8 injected faults), 0 lost, 0 partial, 0 unexplained, verify clean before/after gc, recovery 40/40", "disk-final/, disk/"),
    ("V4", "V", "FAIL", "= R11-3 (recovery criterion)", "r11/final/"),
    ("V5", "V", "FAIL", "120 s, 4 writers + 4 searchers, cache 2 namespaces, merges, GC and checkpoints: 0 errors, 82,277 citations byte-exact, every acked token found, verify clean; but 71/280 hit lists after quiescence differ from a fresh rebuild (criterion failed). The baseline binary's own fresh builds of identical input also differ (risk R-20); the mechanism is not isolated", "v5/v5.json, v6/lme-base-repeat.txt"),
    ("V6", "V", "PARTIAL", "hit lists identical on the same store in both directions (base on cand store = cand hash, cand on base store = base hash); citations byte-exact; LongMemEval recall identical; ingest P-NI PASS (1.054 [0.936, 1.054]); B2 latency P-NI PASS (p95 0.983 [0.953, 1.077]). Not met as written: stored bytes identical (segment bytes vary between runs of the baseline itself by 2.2 KB of 794 MB; manifests +41 B each from the documented operation id)", "v6/, b2/, compat/compat.json"),
    ("V7", "V", "NOT-RUN", "10M fragments and competitive engines not run (host and session time); LongMemEval run as part of V6", "docs/PHASE1.5.md"),
    ("REMOTE", "infra", "BLOCKED", "real R2/S3: no authorized credentials or bucket", "docs/PHASE1_CLOSURE.md"),
    ("PORT", "infra", "NOT-RUN", "Windows and macOS hosts unavailable; no change to platform code since Phase 1.4 except libc::statvfs (Unix, cfg-gated)", "docs/PORTABILITY.md"),
]

RISKS = [
    ("R-15", "crossbeam-epoch 0.9.21: Stacked Borrows violation (fixed on main only) and unreleased ordering fixes #1355/#1363", "low", "medium", "update to 0.9.22 when published; rerun bench/p15/r12/run.sh"),
    ("R-16", "inline merges on the writer thread: p99 PUT latency x2.0 on sequential small PUTs and a search/PUT latency spike per commit-count merge under open-loop load (R11-3 recovery)", "high", "medium", "tune --merge-every-commits / --merge-max-input-bytes; move merges off the writer thread only with a new ordering argument"),
    ("R-17", "obsolete storage is bounded by grace x write rate, not by a fixed size", "medium", "low", "--max-store-bytes, a shorter --gc-grace-secs (lease adapts)"),
    ("R-18", "remote durability unvalidated (no R2/S3 run)", "high", "high", "run s3_real with NMM_S3_REAL_TESTS=1 against a dedicated bucket"),
    ("R-19", "power-loss durability not tested (SIGKILL and simulated loss only)", "medium", "high", "physical power-cut testing on target hardware"),
    ("R-20", "hit lists depend on how the index was built (incremental vs rebuild, separate builds of identical input); I-R1 holds per index generation only", "high", "medium", "decide whether cross-build determinism is required; if so, define tie-breaking and statistics independent of segment layout"),
    ("R-21", "after merges, nmm verify reports 'checkpoint ignored ... not a prefix of the manifest' and scans segment footers", "medium", "low", "observed in disk-pressure runs; verify clean; open cost only; not investigated"),
    ("R-22", "V1 24 h endurance not run in Phase 1.5", "n/a", "high", "external run per docs/V1_ENDURANCE_HANDOFF.md"),
    ("R-P1", "search on a namespace with no visible fragment widens to exhaustion (from Phase 1.4)", "medium", "low", "open"),
]


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "bench-results/p1.5/acceptance.json"
    gates = [dict(zip(("id", "tier", "status", "summary", "evidence"), g)) for g in GATES]
    pending = [g["id"] for g in gates if g["status"] is None]
    if pending:
        raise SystemExit(f"gates without a status: {pending}")
    req = {g["id"]: g["status"] for g in gates if g["tier"] == "P0" or g["id"] in ("V2", "V3", "V4", "V5", "V6")}
    fails = [k for k, v in req.items() if v == "FAIL"]
    not_pass = [k for k, v in req.items() if v != "PASS"]
    verdicts = {
        "local_core_stability": "GO" if not not_pass else ("FAIL" if fails else "NO-GO"),
        "remote_durability": "BLOCKED",
        "portability": "PARTIAL",
        "production_readiness": "NO-GO",
    }
    json.dump({"phase": "1.5", "baseline": "e8eeafa", "gates": gates, "required_for_go": sorted(req), "verdicts": verdicts,
               "risks": [dict(zip(("id", "risk", "likelihood", "impact", "mitigation"), r)) for r in RISKS]},
              open(out, "w"), indent=1)
    print(json.dumps(verdicts))


if __name__ == "__main__":
    main()
