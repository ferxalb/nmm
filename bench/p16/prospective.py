#!/usr/bin/env python3
"""Write bench-results/p1.6/acceptance-prospective.json: the Phase 1.6 evidence evaluated under
the prospective acceptance contract (docs/ACCEPTANCE_CONTRACT.md, ADR-0001, 2026-12-12).

Informative only. The historical matrix (bench-results/p1.6/acceptance.json) is read, never
modified; its V6 FAIL and B2 FAIL stand. Under the contract V6' replaces V6, G-WP99/G-FRESH/G-MAINT
are required, and B2 is EXTERNAL VALIDATION REQUIRED (ADR-0001 D4), i.e. pending, so the
prospective verdict cannot be GO until the external campaign reports.

Usage: prospective.py [IN] [OUT]"""
import json, sys

src = sys.argv[1] if len(sys.argv) > 1 else "bench-results/p1.6/acceptance.json"
out = sys.argv[2] if len(sys.argv) > 2 else "bench-results/p1.6/acceptance-prospective.json"
hist = json.load(open(src))
g = {x["id"]: x for x in hist["gates"]}

required = sorted([k for k, x in g.items() if x["tier"] == "P0"] + ["V2", "V3", "V4", "V5", "V6'", "G-WP99", "G-FRESH", "G-MAINT"])
status = {k: g[k]["status"] for k in required}
regress = {"B2": "EXTERNAL VALIDATION REQUIRED", "INGEST": g["INGEST"]["status"], "LME": g["LME"]["status"]}

not_pass = [k for k, v in status.items() if v != "PASS"]
reg_open = [k for k, v in regress.items() if v != "PASS"]
if not_pass:
    verdict = "FAIL" if any(status[k] == "FAIL" for k in not_pass) else "NO-GO"
elif reg_open:
    verdict = "NOT GO - PENDING EXTERNAL VALIDATION (" + ", ".join(reg_open) + ")"
else:
    verdict = "GO"

json.dump({
    "phase": "1.6", "kind": "prospective (informative)", "contract": "docs/ACCEPTANCE_CONTRACT.md",
    "decision_record": "docs/adr/ADR-0001-phase1.6-owner-decisions.md", "date": "2026-12-12",
    "source_matrix": src, "final_candidate": hist["final_candidate"],
    "required": status, "pinned_regressions": regress,
    "b2_local_result": {"status": g["B2"]["status"], "summary": g["B2"]["summary"], "evidence": g["B2"]["evidence"]},
    "v6_historical": {"status": g["V6"]["status"], "note": "preserved; V6' replaces V6 for future campaigns only"},
    "note": "V6' was preregistered before any Phase 1.6 measurement (PHASE1.6_PLAN.md 4.3) but approved after results were seen; its application here is informative, binding only for future campaigns",
    "verdicts": {
        "historical_local_core_stability": hist["verdicts"]["local_core_stability"],
        "prospective_local_core_stability": verdict,
        "remote_durability": hist["verdicts"]["remote_durability"],
        "portability": hist["verdicts"]["portability"],
        "production_readiness": "NO-GO",
    },
}, open(out, "w"), indent=1)
print(verdict)
