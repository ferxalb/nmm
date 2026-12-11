#!/usr/bin/env python3
"""Summarize reps.sh output: per ns/mode/metric, median and min-max over repetitions for A and B,
ratio of medians, and whether ranges are disjoint (gain beyond run-to-run variance).
Also checks every repetition's hit lists are identical between A and B and across reps.
Usage: summarize_reps.py DIR > summary.json"""
import glob, gzip, json, os, statistics, sys
d = sys.argv[1]
load = lambda p: json.load(gzip.open(p) if p.endswith(".gz") else open(p))
runs = {w: [load(p) for p in sorted(glob.glob(os.path.join(d, f"{w}-r*.json*")))] for w in "AB"}
out = {"dir": d, "reps": {w: len(v) for w, v in runs.items()},
       "bin": {w: v[0]["bin_sha256"] for w, v in runs.items()}, "rows": [], "hit_lists": {}}
for ns in runs["A"][0]["ns"]:
    for mode in ("refs_only", "text"):
        ref = runs["A"][0]["ns"][ns][mode]["hits"]
        diff = sum(1 for w in "AB" for r in runs[w] for x, y in zip(ref, r["ns"][ns][mode]["hits"]) if x != y)
        out["hit_lists"][f"{ns}/{mode}"] = {"lists_per_run": len(ref), "differing_lists_total": diff}
        for lat in ("http_latency", "engine_latency"):
            for p in ("p50_ms", "p95_ms", "p99_ms", "max_ms"):
                a = [r["ns"][ns][mode][lat][p] for r in runs["A"]]
                b = [r["ns"][ns][mode][lat][p] for r in runs["B"]]
                ma, mb = statistics.median(a), statistics.median(b)
                out["rows"].append({"ns": ns, "mode": mode, "lat": lat, "pct": p, "A_median": round(ma, 3),
                    "A_range": [round(min(a), 3), round(max(a), 3)], "B_median": round(mb, 3),
                    "B_range": [round(min(b), 3), round(max(b), 3)], "speedup": round(ma / mb, 2) if mb else None,
                    "disjoint": max(b) < min(a) or max(a) < min(b)})
json.dump(out, sys.stdout, indent=1)
print()
for r in out["rows"]:
    if r["pct"] in ("p95_ms", "p99_ms"):
        print(f'{r["ns"]:12} {r["mode"]:9} {r["lat"][:6]} {r["pct"][:3]} A {r["A_median"]:8.3f} {r["A_range"]}  B {r["B_median"]:7.3f} {r["B_range"]}  x{r["speedup"]} {"" if r["disjoint"] else "OVERLAP"}', file=sys.stderr)
print(out["hit_lists"], file=sys.stderr)
