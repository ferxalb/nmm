#!/usr/bin/env python3
"""Phase 1 closure (R-23 diagnostics, no rerun): query throughput between consecutive RSS samples
of each Phase 1.6 B2 churn run (`rss_samples` hold time and completed-query count every 100
queries). A one-time warm-up shows as low early rates that rise during the run.
Usage: b2_rate_profile.py DIR (e.g. bench-results/p1.6/accept/b2)"""
import json, os, sys
d = sys.argv[1]
out = {}
for f in sorted(os.listdir(d)):
    if not (f.endswith(".json") and "-r" in f):
        continue
    j = json.load(open(os.path.join(d, f)))
    s = j["churn"]["rss_samples"]
    rates = [round((b["q"] - a["q"]) / (b["t"] - a["t"])) for a, b in zip(s, s[1:]) if b["t"] > a["t"] and b["q"] > a["q"]]
    out[f[:-5]] = {"wall_s": j["churn"]["wall_s"], "p95_ms": round(j["churn"]["latency"]["p95_ms"], 3), "rates_q_per_s": rates,
                   "first3_mean": round(sum(rates[:3]) / 3), "last3_mean": round(sum(rates[-3:]) / 3)}
print(json.dumps(out, indent=1))
