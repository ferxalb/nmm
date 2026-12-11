#!/usr/bin/env python3
"""Phase 1.4 B4 verdict (plan amendment M5): max RSS over the last 10 % of the run must be
<= max RSS over the 10-20 % window + 16 MiB. Also reports means, budget samples and latency.
Usage: b4_verdict.py sustained.json[.gz]"""
import gzip, json, sys

p = sys.argv[1]
j = json.load(gzip.open(p) if p.endswith(".gz") else open(p))
c = j["churn"]
rs = c["rss_samples"]
T = max(s["t"] for s in rs)


def win(a, b):
    return [s["rss_kib"] / 1024 for s in rs if a * T <= s["t"] <= b * T and s["rss_kib"]]


early, late = win(0.10, 0.20), win(0.90, 1.0)
ok = max(late) <= max(early) + 16
L = c["latency"]
print(json.dumps({
    "duration_s": T, "rss_samples": len(rs), "queries": len(c.get("latency_t", [])) or L.get("n"),
    "early_window_max_mib": round(max(early), 1), "early_window_mean_mib": round(sum(early) / len(early), 1),
    "late_window_max_mib": round(max(late), 1), "late_window_mean_mib": round(sum(late) / len(late), 1),
    "growth_max_mib": round(max(late) - max(early), 1), "vm_hwm_mib": round(c["vm_hwm_kib"] / 1024, 1),
    "cgroup_peak_mib": round(((c.get("cgroup") or {}).get("max_usage_bytes") or 0) / 2**20, 1),
    "budget_over_limit_samples": c["budget_over_limit_samples"], "budget_samples": len(c["budget_samples"]),
    "p50_ms": L.get("p50_ms"), "p95_ms": L.get("p95_ms"), "p99_ms": L.get("p99_ms"), "status": c.get("status"),
    "verdict": "PASS" if ok else "FAIL"}, indent=1))
