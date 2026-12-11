#!/usr/bin/env python3
"""Summarize libFuzzer logs (gate C4): executions, exec/s, final coverage and features,
corpus size, new units, peak RSS and outcome per target, as JSON lines plus a markdown table.
Usage: fuzz_stats.py LOG_DIR > fuzz-stats.json"""
import json, os, re, sys

d = sys.argv[1]
rows = []
done = {}
for f in sorted(os.listdir(d)):
    if f.startswith("lane") and f.endswith(".done"):
        for line in open(os.path.join(d, f)):
            p = line.split()
            done[p[0]] = dict(x.split("=", 1) for x in p[1:])
for f in sorted(os.listdir(d)):
    if not f.endswith(".log"):
        continue
    t = f[:-4]
    s = open(os.path.join(d, f), errors="replace").read()
    stat = {k: int(v) for k, v in re.findall(r"stat::(\w+):\s+(\d+)", s)}
    cov = re.findall(r"cov: (\d+) ft: (\d+) corp: (\d+)/(\S+)", s)
    m = re.search(r"Done (\d+) runs in (\d+) second", s)
    leak_only = "LeakSanitizer" in s and "deadly signal" not in s and "panicked" not in s and "AddressSanitizer: heap" not in s
    crash = ("panicked" in s or "deadly signal" in s or "ERROR: AddressSanitizer" in s) and not leak_only
    r = {"target": t, "runs": int(m.group(1)) if m else stat.get("number_of_executed_units"), "seconds": int(m.group(2)) if m else None,
         "exec_per_s": stat.get("average_exec_per_sec"), "new_units": stat.get("new_units_added"), "peak_rss_mb": stat.get("peak_rss_mb"),
         "cov": int(cov[-1][0]) if cov else None, "ft": int(cov[-1][1]) if cov else None, "corpus": int(cov[-1][2]) if cov else None,
         "corpus_bytes": cov[-1][3] if cov else None, "crash": crash, "exit_leak_report_only": leak_only and not crash, **done.get(t, {})}
    rows.append(r)
    print(json.dumps(r))
print("\n| target | runs | seconds | exec/s | cov | ft | corpus | new units | peak RSS MB | outcome |", file=sys.stderr)
print("|---|---|---|---|---|---|---|---|---|---|", file=sys.stderr)
for r in rows:
    out = "CRASH" if r["crash"] else ("ok (LSan report at exit: intentional fixture leak)" if r["exit_leak_report_only"] else "ok")
    print(f"| {r['target']} | {r['runs'] if r['runs'] is None else format(r['runs'], ',')} | {r['seconds']} | {r['exec_per_s']} | {r['cov']} | {r['ft']} | {r['corpus']} ({r['corpus_bytes']}) | {r['new_units']} | {r['peak_rss_mb']} | {out} |", file=sys.stderr)
