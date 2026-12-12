#!/usr/bin/env python3
"""Paired ABBA end-to-end benchmark on a real Rust source corpus:
bulk ingest (`nmm put --no-index`), index build (`nmm index`), cold & warm search
(`nmm search --json`), storage/index footprint, peak RSS, CPU time, and exact
hit-list equivalence between baseline and candidate binaries.
"""
import argparse
import hashlib
import json
import os
import resource
import shutil
import subprocess
import tempfile
import time
from pathlib import Path


QUERIES = [
    "unsafe transmute",
    "HashMap insert",
    "RwLock write",
    "BufWriter flush",
    "sync_all",
    "blake3 hash",
    "zstd compress",
    "BinaryHeap peek",
    "AtomicU64 Ordering",
    "File options create",
    "serde Deserialize",
    "Error InvalidInput",
    "Iterator collect",
    "Vec with_capacity",
    "Arc clone",
    "Mutex lock unwrap",
    "SeekFrom Start",
    "Utf8Error valid_up_to",
    "BTreeMap range",
    "Result Ok Err",
    "std io Write",
    "thread spawn",
    "Duration from_millis",
    "Instant now elapsed",
]


def run_measured(cmd, env):
    t0 = time.perf_counter()
    ru0 = resource.getrusage(resource.RUSAGE_CHILDREN)
    p = subprocess.run(cmd, env=env, capture_output=True, text=True)
    dt = time.perf_counter() - t0
    ru1 = resource.getrusage(resource.RUSAGE_CHILDREN)
    if p.returncode != 0:
        raise RuntimeError(f"cmd failed ({p.returncode}): {cmd}\nstderr:\n{p.stderr}")
    cpu = (ru1.ru_utime - ru0.ru_utime) + (ru1.ru_stime - ru0.ru_stime)
    return {
        "wall_s": dt,
        "cpu_s": cpu,
        "stdout": p.stdout,
        "stderr": p.stderr,
    }


def run_with_time_l(cmd, env):
    """Run via /usr/bin/time -l on macOS to capture exact per-process peak RSS."""
    t0 = time.perf_counter()
    p = subprocess.run(["/usr/bin/time", "-l"] + cmd, env=env, capture_output=True, text=True)
    dt = time.perf_counter() - t0
    if p.returncode != 0:
        raise RuntimeError(f"cmd failed ({p.returncode}): {cmd}\nstderr:\n{p.stderr}")
    rss_bytes = 0
    user_s = 0.0
    sys_s = 0.0
    for line in p.stderr.splitlines():
        s = line.strip()
        if "maximum resident set size" in s:
            try:
                rss_bytes = int(s.split()[0])
            except ValueError:
                pass
        elif " real " in line and " user " in line and " sys" in line:
            parts = line.split()
            for idx, tok in enumerate(parts):
                if tok == "user" and idx > 0:
                    user_s = float(parts[idx - 1])
                elif tok == "sys" and idx > 0:
                    sys_s = float(parts[idx - 1])
    return {
        "wall_s": dt,
        "cpu_s": user_s + sys_s,
        "peak_rss_kib": rss_bytes // 1024,
        "stdout": p.stdout,
        "stderr": p.stderr,
    }


def dir_bytes(p: Path) -> int:
    total = 0
    for root, _, files in os.walk(p):
        for f in files:
            try:
                total += (Path(root) / f).stat().st_size
            except OSError:
                pass
    return total


def eval_one(binary: str, corpus: Path):
    tmp = tempfile.mkdtemp(prefix="nmm-src-")
    try:
        store = Path(tmp) / "store"
        env = dict(os.environ)
        env["NMM_STORE"] = str(store)

        run_measured([binary, "init"], env)
        put_r = run_with_time_l([binary, "put", "--no-index", "src", str(corpus)], env)
        idx_r = run_with_time_l([binary, "index"], env)
        stats_r = run_measured([binary, "stats", "--json"], env)
        stats = json.loads(stats_r["stdout"])
        store_bytes = dir_bytes(store)
        index_bytes = dir_bytes(store / "index")

        # Cold-ish CLI search + exact hit signature check
        cold_us = []
        warm_us = []
        sig = hashlib.sha256()
        for q in QUERIES:
            r1 = run_measured([binary, "search", "src", q, "-k", "10", "--no-refresh", "--json"], env)
            j1 = json.loads(r1["stdout"])
            cold_us.append(j1["timings"]["total_us"])
            r2 = run_measured([binary, "search", "src", q, "-k", "10", "--no-refresh", "--json"], env)
            j2 = json.loads(r2["stdout"])
            warm_us.append(j2["timings"]["total_us"])
            rows = [
                (h["key"], h["version"], h["offset"], h["len"], h["fragment"], round(h["score"], 5))
                for h in j1["hits"]
            ]
            sig.update(q.encode())
            sig.update(json.dumps(rows, separators=(",", ":")).encode())

        ver_r = run_measured([binary, "verify", "--json"], env)
        ver = json.loads(ver_r["stdout"])
        assert not ver.get("errors"), f"verify errors: {ver}"

        cold_us.sort()
        warm_us.sort()
        return {
            "put_wall_s": round(put_r["wall_s"], 4),
            "put_cpu_s": round(put_r["cpu_s"], 4),
            "put_peak_rss_kib": put_r["peak_rss_kib"],
            "index_wall_s": round(idx_r["wall_s"], 4),
            "index_cpu_s": round(idx_r["cpu_s"], 4),
            "index_peak_rss_kib": idx_r["peak_rss_kib"],
            "logical_bytes": stats["logical_bytes_all_versions"],
            "physical_bytes": stats["physical_bytes"],
            "store_disk_bytes": store_bytes,
            "index_disk_bytes": index_bytes,
            "search_cold_p50_us": cold_us[len(cold_us) // 2],
            "search_warm_p50_us": warm_us[len(warm_us) // 2],
            "search_warm_p95_us": warm_us[int(len(warm_us) * 0.95)],
            "hit_sig": sig.hexdigest(),
            "verify_ok": True,
        }
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--cand", required=True)
    ap.add_argument("--corpus", required=True)
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    corpus = Path(args.corpus)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    rows = []
    for rep in range(args.reps):
        order = [("base", args.base), ("cand", args.cand)] if rep % 2 == 0 else [("cand", args.cand), ("base", args.base)]
        pair = {"rep": rep}
        for arm, b in order:
            r = eval_one(b, corpus)
            r["arm"] = arm
            r["rep"] = rep
            pair[arm] = r
            rows.append(r)
            print(
                f"rep={rep} arm={arm} put={r['put_wall_s']}s(rss={r['put_peak_rss_kib']}KiB) "
                f"idx={r['index_wall_s']}s(rss={r['index_peak_rss_kib']}KiB) "
                f"warm_p50={r['search_warm_p50_us']}us sig={r['hit_sig'][:12]}",
                flush=True,
            )
        assert pair["base"]["hit_sig"] == pair["cand"]["hit_sig"], (
            f"HIT SIGNATURE MISMATCH at rep {rep}: base={pair['base']['hit_sig']} cand={pair['cand']['hit_sig']}"
        )
    with out.open("w") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    print(f"wrote {len(rows)} rows to {out} (all hit signatures identical)")


if __name__ == "__main__":
    main()
