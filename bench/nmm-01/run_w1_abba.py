#!/usr/bin/env python3
"""Run alternating ABBA paired reps of write_guard.py and output JSONL + bootstrap CI summary.

Usage:
  run_w1_abba.py --base BIN1 --cand BIN2 --out OUT.jsonl --reps 5 --n 1500 --size 4096 --settle 1.0 [--compressible]
"""
import argparse, json, os, shutil, subprocess, sys
from ab_stats import summarize


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--cand", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--reps", type=int, default=5)
    ap.add_argument("--n", type=int, default=1500)
    ap.add_argument("--size", type=int, default=4096)
    ap.add_argument("--settle", type=float, default=1.0)
    ap.add_argument("--work", default="/tmp/nmm-w1-abba")
    ap.add_argument("--compressible", action="store_true")
    ap.add_argument("extra", nargs="*")
    a = ap.parse_args()

    os.makedirs(a.work, exist_ok=True)
    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    here = os.path.dirname(os.path.abspath(__file__))
    wg = os.path.join(here, "write_guard.py")

    rows = []
    with open(a.out, "w") as fout:
        for rep in range(a.reps):
            order = [("base", a.base), ("cand", a.cand)] if rep % 2 == 0 else [("cand", a.cand), ("base", a.base)]
            for label, binp in order:
                st = os.path.join(a.work, f"r{rep}-{label}")
                cmd = [
                    sys.executable, wg,
                    "--bin", binp, "--store", st,
                    "--n", str(a.n), "--size", str(a.size),
                    "--settle", str(a.settle),
                    "--label", label, "--rep", str(rep),
                    "--seed", str(20261212 + rep),
                ]
                if a.compressible:
                    cmd.append("--compressible")
                cmd.extend(a.extra)
                out = subprocess.check_output(cmd, text=True).strip()
                row = json.loads(out)
                rows.append(row)
                fout.write(json.dumps(row) + "\n")
                fout.flush()
                shutil.rmtree(st, ignore_errors=True)
                try:
                    os.remove(st + ".serve.log")
                except OSError:
                    pass

    summary = {
        "reps": a.reps,
        "n": a.n,
        "size": a.size,
        "compressible": a.compressible,
        "metrics": {
            "lat_p50_ms": summarize(rows, "lat_p50_ms", "median", margin_upper=1.10),
            "lat_p95_ms": summarize(rows, "lat_p95_ms", "median", margin_upper=1.10),
            "lat_p99_ms": summarize(rows, "lat_p99_ms", "median", margin_upper=1.10),
            "lat_p999_ms": summarize(rows, "lat_p999_ms", "median"),
            "commits_per_s": summarize(rows, "commits_per_s", "mean", margin_lower=0.90),
            "server_cpu_s": summarize(rows, "server_cpu_s", "median"),
            "peak_rss_kib": summarize(rows, "peak_rss_kib", "median"),
            "disk_total_bytes": summarize(rows, "disk_total_bytes", "median"),
        },
    }
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
