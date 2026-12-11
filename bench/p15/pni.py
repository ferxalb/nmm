#!/usr/bin/env python3
"""Phase 1.5 preregistered statistic (PHASE1.5_PLAN.md, P-NI).

Reads JSON lines with a "rep" and a "label" ("base" / "cand") per line, extracts one number per
line with a dotted path (e.g. "lat_p50_ms" or "openloop.search.p95"), and reports:

- the per-rep values of both binaries,
- the ratio candidate/baseline of the median over reps (--stat median, latencies) or of the mean
  (--stat mean, throughputs and byte counts),
- a 95 % bootstrap CI of that ratio: 10,000 resamples of the rep indices with replacement
  (paired: a resampled rep brings both of its runs), fixed seed 15.

Usage: pni.py FILE.jsonl PATH [--stat median|mean] [--margin-upper 1.10 | --margin-lower 0.90]
Prints one JSON object. Exits 0 either way; the verdict is in the "verdict" field.
"""
import argparse, json, random, statistics


def get(d, path):
    for k in path.split("."):
        d = d[k]
    return float(d)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("file")
    ap.add_argument("path")
    ap.add_argument("--stat", choices=["median", "mean"], default="median")
    ap.add_argument("--margin-upper", type=float)
    ap.add_argument("--margin-lower", type=float)
    ap.add_argument("--resamples", type=int, default=10_000)
    ap.add_argument("--seed", type=int, default=15)
    a = ap.parse_args()
    by = {}
    for line in open(a.file):
        line = line.strip()
        if not line:
            continue
        d = json.loads(line)
        by.setdefault(int(d["rep"]), {})[d["label"]] = get(d, a.path)
    reps = sorted(r for r, v in by.items() if "base" in v and "cand" in v)
    f = statistics.median if a.stat == "median" else statistics.fmean
    base = [by[r]["base"] for r in reps]
    cand = [by[r]["cand"] for r in reps]
    ratio = f(cand) / f(base)
    rnd = random.Random(a.seed)
    boots = []
    for _ in range(a.resamples):
        idx = [rnd.randrange(len(reps)) for _ in reps]
        b = f([base[i] for i in idx])
        if b == 0:
            continue
        boots.append(f([cand[i] for i in idx]) / b)
    boots.sort()
    lo = boots[int(0.025 * len(boots))]
    hi = boots[min(len(boots) - 1, int(0.975 * len(boots)))]
    out = {"file": a.file, "path": a.path, "stat": a.stat, "reps": len(reps), "base": base, "cand": cand,
           "ratio": round(ratio, 4), "ci95": [round(lo, 4), round(hi, 4)], "resamples": len(boots), "seed": a.seed}
    if a.margin_upper is not None:
        out["margin_upper"] = a.margin_upper
        out["verdict"] = "PASS" if hi <= a.margin_upper and len(reps) >= 5 else "FAIL"
    elif a.margin_lower is not None:
        out["margin_lower"] = a.margin_lower
        out["verdict"] = "PASS" if lo >= a.margin_lower and len(reps) >= 5 else "FAIL"
    print(json.dumps(out))


if __name__ == "__main__":
    main()
