#!/usr/bin/env python3
"""Print markdown tables for the Phase 1.4 B2 (churn reps) and B3 (budget sweep) results.
Usage: summarize.py b2 DIR | summarize.py b3 DIR"""
import json, os, statistics, sys


def b2(d):
    rows = []
    for who in ("base", "cand"):
        for i in range(1, 100):
            p = os.path.join(d, f"{who}-r{i}.json")
            if not os.path.exists(p):
                break
            j = json.load(open(p)); c = j["churn"]; L = c["latency"]
            rows.append((who, i, L["p50_ms"], L["p95_ms"], L["p99_ms"], c["vm_hwm_kib"] / 1024,
                         (c["cgroup"] or {}).get("max_usage_bytes", 0) / 2**20, j.get("differing_hit_lists"), j["hits_sha256"][:12]))
    print("| binary | rep | p50 ms | p95 ms | p99 ms | peak RSS (VmHWM) MiB | cgroup peak MiB | differing hit lists vs cache-64 | hit-list sha256 |")
    print("|---|---|---|---|---|---|---|---|---|")
    for r in sorted(rows, key=lambda r: (r[1], r[0])):
        print(f"| {r[0]} | {r[1]} | {r[2]:.2f} | {r[3]:.2f} | {r[4]:.2f} | {r[5]:.0f} | {r[6]:.0f} | {'—' if r[7] is None else r[7]} | `{r[8]}` |")
    for who in ("base", "cand"):
        p95 = [r[3] for r in rows if r[0] == who]; hw = [r[5] for r in rows if r[0] == who]
        if p95:
            print(f"\n{who}: p95 median {statistics.median(p95):.2f} ms (range {min(p95):.2f}-{max(p95):.2f}); peak RSS max {max(hw):.0f} MiB")


def b3(d):
    j = json.load(open(os.path.join(d, "sweep.json")))
    print("| budget MiB | WS × | WS ns (replicas) | pattern | p50 ms | p95 ms | p99 ms | ok | 503 | budget peak MiB | samples > budget | waits | VmHWM MiB |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for c in j["cells"]:
        if not c.get("feasible"):
            print(f"| {c['budget_mib']} | {c['k']} | — | **infeasible** ({c.get('reason')}) | | | | | | | | | |")
            continue
        if "error" in c:
            print(f"| {c['budget_mib']} | {c['k']} | {c['ws_namespaces']} | {c['pattern']} | error | | | | | | | | |")
            continue
        rep = c["ws_namespaces"] - (8 - len(c["inadmissible"]))
        cell = json.load(open(os.path.join(d, f"b{c['budget_mib']}-k{c['k']}-{c['pattern']}.json")))
        waits = cell["churn"]["final_cache_stats"].get("admission_waits", "—")
        print(f"| {c['budget_mib']} | {c['k']} | {c['ws_namespaces']} ({max(rep, 0)}) | {c['pattern']} | {c['p50_ms']:.1f} | {c['p95_ms']:.1f} | {c['p99_ms']:.1f} | "
              f"{c['ok']} | {c['rejected_503']} | {c['budget_peak_bytes'] / 2**20:.1f} | {c['over_limit_samples']}/{c['samples']} | {waits} | {c['vm_hwm_mib']:.0f} |")
    over = sum(c.get("over_limit_samples", 0) for c in j["cells"])
    peak_ok = all(c["budget_peak_bytes"] <= c["budget_limit"] for c in j["cells"] if "budget_peak_bytes" in c)
    print(f"\nTotal samples above budget: {over}. Every cell's peak <= limit: {peak_ok}.")


{"b2": b2, "b3": b3}[sys.argv[1]](sys.argv[2])
