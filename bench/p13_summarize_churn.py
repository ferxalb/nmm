#!/usr/bin/env python3
"""Summarize p13_churn_reps.sh output: per-rep churn/ref p95, medians, min/max, RSS, diffs.
Usage: p13_summarize_churn.py DIR [--json OUT]"""
import glob, json, os, statistics, sys
d = sys.argv[1]
rows = {}
for who in ("base", "cand"):
    rs = [json.load(open(f)) for f in sorted(glob.glob(os.path.join(d, f"{who}-r*.json")))]
    if not rs: continue
    g = lambda k, part="churn": [r[part]["latency"][k] for r in rs]
    rows[who] = {
        "reps": len(rs),
        "churn_p50_ms": g("p50_ms"), "churn_p95_ms": g("p95_ms"), "churn_p99_ms": g("p99_ms"), "churn_max_ms": g("max_ms"),
        "ref_p95_ms": g("p95_ms", "reference_cache64"), "ref_p99_ms": g("p99_ms", "reference_cache64"),
        "churn_rss_max_mib": [max(r["churn"]["rss_kib_every_100"]) / 1024 for r in rs],
        "ref_rss_max_mib": [max(r["reference_cache64"]["rss_kib_every_100"]) / 1024 for r in rs],
        "differing_hit_lists": [r["differing_hit_lists"] for r in rs],
    }
out = {}
for who, r in rows.items():
    out[who] = {k: (v if k in ("reps",) else {"values": [round(x, 3) for x in v], "median": round(statistics.median(v), 3), "min": round(min(v), 3), "max": round(max(v), 3)}) for k, v in r.items()}
if "base" in out and "cand" in out:
    b, c = out["base"]["churn_p95_ms"], out["cand"]["churn_p95_ms"]
    out["speedup_churn_p95_median"] = round(b["median"] / c["median"], 2)
    out["beyond_variance"] = c["max"] < b["min"]
print(json.dumps(out, indent=1))
if "--json" in sys.argv:
    json.dump(out, open(sys.argv[sys.argv.index("--json") + 1], "w"), indent=1)
