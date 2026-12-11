#!/usr/bin/env python3
"""Phase 1.5 R11-3 verdict from one bench/p15/overload_runs.sh output directory.

Criteria (PHASE1.5_PLAN.md R11-3):
  - every phase: every scheduled request is accounted for (served, 503, other status,
    connection error, timeout, client cap) and the server is alive at the end;
  - 200 %: 503s observed, every 503 carries Retry-After, goodput >= 90 % of capacity;
  - server-side queueing <= the deadline: by construction a worker answers 503 to any request
    that waited longer than --deadline-ms; reported here from the server counters;
  - recovery (the 50 % phase that follows 200 %): from second 10 on, no 503 and every second's
    p99 within 2x the phase's steady p99 (median of the per-second p99 over its second half).

Usage: r11_verdict.py DIR   Prints one JSON object.
"""
import json, os, statistics, sys


def metrics(path):
    out = {}
    for line in open(path):
        k, _, v = line.partition(" ")
        try:
            out[k] = float(v)
        except ValueError:
            pass
    return out


def main():
    d = sys.argv[1]
    cap = float(open(os.path.join(d, "capacity.txt")).read())
    res = {"dir": d, "capacity_req_s": cap, "phases": {}}
    ok = True
    for ph in ("100", "120", "200", "r50"):
        o = json.load(open(os.path.join(d, f"open-{ph}.json")))
        mb, ma = metrics(os.path.join(d, f"metrics-before-{ph}.txt")), metrics(os.path.join(d, f"metrics-after-{ph}.txt"))
        delta = {k: ma.get(k, 0) - mb.get(k, 0) for k in ma if k.startswith("nmm_http_")}
        p = {k: o.get(k) for k in ("rate", "scheduled", "accounted", "all_accounted", "ok", "rejected_503", "rejected_503_no_retry_after",
                                    "other_status", "conn_error", "timeout", "client_capped", "ok_per_s", "peak_open_connections")}
        p["goodput_vs_capacity"] = round(o["ok_per_s"] / cap, 3)
        p["search"] = o.get("search")
        p["server_delta"] = {k: v for k, v in delta.items() if v}
        ok &= bool(o["all_accounted"])
        if ph == "200":
            p["pass_503_observed"] = o["rejected_503"] > 0
            p["pass_retry_after"] = o["rejected_503_no_retry_after"] == 0
            p["pass_goodput"] = o["ok_per_s"] >= 0.9 * cap
            ok &= p["pass_503_observed"] and p["pass_retry_after"] and p["pass_goodput"]
        if ph == "r50":
            tl = [t for t in o.get("timeline", []) if t["p99"] is not None]
            half = [t["p99"] for t in tl if t["s"] >= len(tl) // 2]
            steady = statistics.median(half) if half else None
            bad = [t["s"] for t in o.get("timeline", []) if t["s"] >= 10 and (t["n503"] > 0 or (t["p99"] is not None and steady is not None and t["p99"] > 2 * steady))]
            p["steady_p99_ms"] = steady
            p["late_seconds_after_10s"] = bad
            p["pass_recovery"] = steady is not None and not bad
            ok &= p["pass_recovery"]
        res["phases"][ph] = p
    res["pass"] = bool(ok)
    print(json.dumps(res))


if __name__ == "__main__":
    main()
