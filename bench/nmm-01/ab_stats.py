#!/usr/bin/env python3
"""Paired A/B bootstrap statistics (exact P-NI methodology, seed 15, 10,000 resamples).

Usage: ab_stats.py FILE.jsonl METRIC [--stat median|mean] [--margin-upper X | --margin-lower X]
"""
import argparse, json, random, statistics


def get(d, path):
    for k in path.split("."):
        d = d[k]
    return float(d)


def summarize(rows, path, stat="median", margin_upper=None, margin_lower=None, resamples=10_000, seed=15):
    by = {}
    for d in rows:
        by.setdefault(int(d["rep"]), {})[d["label"]] = get(d, path)
    reps = sorted(r for r, v in by.items() if "base" in v and "cand" in v)
    f = statistics.median if stat == "median" else statistics.fmean
    base = [by[r]["base"] for r in reps]
    cand = [by[r]["cand"] for r in reps]
    b_val = f(base)
    c_val = f(cand)
    ratio = c_val / b_val if b_val != 0 else float("nan")
    rnd = random.Random(seed)
    boots = []
    for _ in range(resamples):
        idx = [rnd.randrange(len(reps)) for _ in reps]
        b = f([base[i] for i in idx])
        if b == 0:
            continue
        boots.append(f([cand[i] for i in idx]) / b)
    boots.sort()
    lo = boots[int(0.025 * len(boots))]
    hi = boots[min(len(boots) - 1, int(0.975 * len(boots)))]
    cand_wins = sum(1 for b, c in zip(base, cand) if c < b)
    out = {
        "metric": path,
        "stat": stat,
        "reps": len(reps),
        "base_stat": round(b_val, 4),
        "cand_stat": round(c_val, 4),
        "abs_diff": round(c_val - b_val, 4),
        "pct_change": round((ratio - 1.0) * 100.0, 2),
        "ratio": round(ratio, 4),
        "ci95": [round(lo, 4), round(hi, 4)],
        "cand_lower_in": f"{cand_wins}/{len(reps)}",
        "base": base,
        "cand": cand,
    }
    if margin_upper is not None:
        out["margin_upper"] = margin_upper
        out["verdict"] = "PASS" if hi <= margin_upper and len(reps) >= 5 else "FAIL"
    elif margin_lower is not None:
        out["margin_lower"] = margin_lower
        out["verdict"] = "PASS" if lo >= margin_lower and len(reps) >= 5 else "FAIL"
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("file")
    ap.add_argument("metrics", nargs="+")
    ap.add_argument("--stat", choices=["median", "mean"], default="median")
    ap.add_argument("--margin-upper", type=float)
    ap.add_argument("--margin-lower", type=float)
    a = ap.parse_args()
    rows = [json.loads(l) for l in open(a.file) if l.strip()]
    for m in a.metrics:
        print(json.dumps(summarize(rows, m, a.stat, a.margin_upper, a.margin_lower)))


if __name__ == "__main__":
    main()
