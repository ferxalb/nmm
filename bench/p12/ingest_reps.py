#!/usr/bin/env python3
"""Phase 1.2 Workstream A: alternating-order ingest repetitions of two binaries with `nmm bench ingest`
(fresh store per run; the command verifies every frame and reconstructs byte-for-byte).
Order alternates A,B / B,A per repetition. Input is COLD: `bench ingest` drops the input files'
page cache before timing (see bench.rs drop_cache_tree). Usage: ingest_reps.py --a BIN --b BIN --reps 5 --out OUT.json [--only name,...]"""
import argparse, hashlib, json, os, platform, shutil, statistics, subprocess, sys, tempfile, time

WORKLOADS = {
    "source_default": ("bench-data/source", [], 3, 0),
    "traj_default": ("bench-data/trajectories", [], 3, 0),
    "traj_g4m_l9": ("bench-data/trajectories", [], 9, 4 << 20),
    "swesmith_g4m_l9": ("bench-data/swesmith_trajs", [], 9, 4 << 20),
    "history_versions": ("bench-data/history", ["--versions"], 3, 0),
    "history_g4m_l9": ("bench-data/history", ["--versions"], 9, 4 << 20),
}

def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()

def run(binp, wl, scratch):
    inp, extra, lvl, grp = WORKLOADS[wl]
    st = os.path.join(scratch, "store")
    shutil.rmtree(st, ignore_errors=True)
    cmd = [binp, "bench", "ingest", inp, "--store", st, "--zstd-level", str(lvl), "--group-bytes", str(grp)] + extra
    t = time.perf_counter()
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    wall = time.perf_counter() - t
    shutil.rmtree(st, ignore_errors=True)
    if p.returncode:
        raise SystemExit(f"{wl} failed: {p.stderr[-2000:]}")
    j = json.loads(p.stdout)
    return {"MBps": j["ingest"]["MBps"], "peak_rss_mib": j["ingest"]["peak_rss_kib"] / 1024, "wall_total_s": wall,
            "physical_bytes": j["stats"]["physical_bytes"], "input_over_physical": j["hypothesis_2GiB_to_120MiB"]["input_over_physical"],
            "verify_errors": j["verify"]["errors"], "byte_mismatches": j["byte_for_byte"]["mismatches"], "raw": j}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", required=True); ap.add_argument("--b", required=True)
    ap.add_argument("--reps", type=int, default=5); ap.add_argument("--out", required=True)
    ap.add_argument("--only", default="")
    a = ap.parse_args()
    wls = [w for w in WORKLOADS if not a.only or w in a.only.split(",")]
    res = {"bins": {"A": [a.a, sha(a.a)], "B": [a.b, sha(a.b)]},
           "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
           "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(), "nproc": os.cpu_count(),
           "kernel": platform.release(), "input": "cold (bench ingest drops input page cache before timing)", "workloads": {}}
    scratch = tempfile.mkdtemp(prefix="nmm-ing-", dir="/home/user/stores")
    for wl in wls:
        runs = {"A": [], "B": []}
        for r in range(a.reps):
            for w in ("AB" if r % 2 == 0 else "BA"):
                x = run(a.a if w == "A" else a.b, wl, scratch)
                runs[w].append(x)
                print(f"{wl} r{r+1} {w}: {x['MBps']:.1f} MB/s ratio {x['input_over_physical']:.2f} rss {x['peak_rss_mib']:.0f} MiB verify {x['verify_errors']}/{x['byte_mismatches']}", flush=True)
        s = {}
        for w in "AB":
            m = [x["MBps"] for x in runs[w]]
            s[w] = {"MBps_median": statistics.median(m), "MBps_range": [min(m), max(m)],
                    "rss_median_mib": statistics.median(x["peak_rss_mib"] for x in runs[w]),
                    "input_over_physical": runs[w][0]["input_over_physical"], "physical_bytes": runs[w][0]["physical_bytes"],
                    "verify_errors": sum(x["verify_errors"] for x in runs[w]), "byte_mismatches": sum(x["byte_mismatches"] for x in runs[w])}
        s["speedup"] = s["B"]["MBps_median"] / s["A"]["MBps_median"]
        s["disjoint"] = s["B"]["MBps_range"][0] > s["A"]["MBps_range"][1] or s["A"]["MBps_range"][0] > s["B"]["MBps_range"][1]
        s["last_raw"] = {w: runs[w][-1]["raw"] for w in "AB"}
        s["runs"] = {w: [{k: v for k, v in x.items() if k != "raw"} for x in runs[w]] for w in "AB"}
        res["workloads"][wl] = s
        json.dump(res, open(a.out, "w"), indent=1)
    shutil.rmtree(scratch, ignore_errors=True)

main()
