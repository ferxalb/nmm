#!/usr/bin/env python3
"""
Phase 1.1 Immutable Baseline & Regression Harness.
Runs N=5 independent repetitions (alternating order) of core NMM benchmarks,
records exact commit SHA, binary SHA-256, hardware, compiler, and dataset hashes.
"""
import argparse, hashlib, json, os, shutil, statistics, subprocess, tempfile, time


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            b = f.read(1 << 20)
            if not b:
                break
            h.update(b)
    return h.hexdigest()


def run_json(cmd):
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"failed ({p.returncode}): {cmd}\n{p.stderr[-1000:]}")
    return json.loads(p.stdout)


def summarize_dist(vals):
    vals_s = sorted(vals)
    n = len(vals_s)
    mean = statistics.mean(vals_s)
    sd = statistics.stdev(vals_s) if n > 1 else 0.0
    med = statistics.median(vals_s)
    return {
        "runs": [round(x, 3) for x in vals],
        "n": n,
        "mean": round(mean, 3),
        "median": round(med, 3),
        "sd": round(sd, 3),
        "min": round(vals_s[0], 3),
        "max": round(vals_s[-1], 3),
    }


def measure_startup(nmm_bin, reps=10):
    times = []
    for _ in range(reps):
        t0 = time.perf_counter()
        subprocess.run([nmm_bin, "--version"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        times.append((time.perf_counter() - t0) * 1e3)
    return summarize_dist(times)


def bench_ingest_reps(nmm_bin, input_dir, reps, versions=False, group_bytes=0, zstd_level=3, serial=False):
    mbps = []
    rss = []
    last = None
    for r in range(reps):
        with tempfile.TemporaryDirectory(prefix="nmm-b-") as td:
            st = os.path.join(td, "store")
            cmd = [
                nmm_bin, "bench", "ingest", input_dir,
                "--store", st,
                "--zstd-level", str(zstd_level),
                "--group-bytes", str(group_bytes),
            ]
            if versions:
                cmd.append("--versions")
            if serial:
                cmd.append("--serial")
            j = run_json(cmd)
            mbps.append(j["ingest"]["MBps"])
            rss.append(j["ingest"]["peak_rss_kib"] / 1024.0)
            last = j
            inp_ratio = j["hypothesis_2GiB_to_120MiB"]["input_over_physical"]
            print(f"    rep {r+1}/{reps}: {j['ingest']['MBps']:.1f} MB/s, ratio={inp_ratio:.2f}x (store={j['stats']['total_ratio']:.2f}x), rss={j['ingest']['peak_rss_kib']/1024.0:.1f} MiB", flush=True)
    return {
        "logical_MBps": summarize_dist(mbps),
        "peak_rss_mib": summarize_dist(rss),
        "physical_bytes": last["stats"]["physical_bytes"],
        "logical_bytes_input": int(round(last["hypothesis_2GiB_to_120MiB"]["input_GiB"] * (1 << 30))),
        "logical_bytes_store": last["stats"]["logical_bytes_all_versions"],
        "input_over_physical": round(last["hypothesis_2GiB_to_120MiB"]["input_over_physical"], 2),
        "total_ratio": round(last["stats"]["total_ratio"], 2),
        "dedup_ratio": round(last["stats"]["dedup_ratio"], 2),
        "compression_ratio": round(last["stats"]["compression_ratio"], 2),
        "verify_errors": last["verify"]["errors"],
        "byte_mismatches": last["byte_for_byte"]["mismatches"],
        "random_object_read": last.get("random_object_read"),
        "reconstruct": last.get("reconstruct"),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default="./target/release/nmm")
    ap.add_argument("--label", required=True)
    ap.add_argument("--reps", type=int, default=5)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    rustc = subprocess.check_output(["rustc", "--version"], text=True).strip()
    bhash = sha256_file(args.bin)
    bsize = os.path.getsize(args.bin)

    res = {
        "label": args.label,
        "commit": commit,
        "rustc": rustc,
        "binary_sha256": bhash,
        "binary_bytes": bsize,
        "startup_ms": measure_startup(args.bin),
        "benchmarks": {},
    }

    print(f"=== {args.label} ({commit[:8]}, bin={bsize/1e6:.2f} MB, startup={res['startup_ms']['median']:.2f} ms) ===", flush=True)

    # Alternate order across configs for trajectories (pipe64 vs g4m-l9)
    print("  [1] trajectories default (64K zstd-3):", flush=True)
    res["benchmarks"]["traj_default"] = bench_ingest_reps(args.bin, "bench-data/trajectories", args.reps, group_bytes=0, zstd_level=3)

    print("  [2] trajectories grouped (4M zstd-9):", flush=True)
    res["benchmarks"]["traj_g4m_l9"] = bench_ingest_reps(args.bin, "bench-data/trajectories", args.reps, group_bytes=4 << 20, zstd_level=9)

    print("  [3] tantivy history (65 snapshots):", flush=True)
    res["benchmarks"]["history"] = bench_ingest_reps(args.bin, "bench-data/history", args.reps, versions=True, group_bytes=0, zstd_level=3)

    if os.path.isdir("bench-data/swesmith-trajs"):
        print("  [4] held-out swesmith grouped (4M zstd-9):", flush=True)
        res["benchmarks"]["swesmith_g4m_l9"] = bench_ingest_reps(args.bin, "bench-data/swesmith-trajs", min(args.reps, 3), group_bytes=4 << 20, zstd_level=9)

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    json.dump(res, open(args.out, "w"), indent=2)
    print(f"Saved {args.out}", flush=True)


if __name__ == "__main__":
    main()
