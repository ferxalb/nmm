#!/usr/bin/env python3
"""
Workstream B (Incremental Checkpoints):
Takes real SWE-agent trajectories from bench-data/trajectories, splits each trajectory
into real prefix snapshots (step 1, step 2, ..., step T — modeling live agent state
checkpointing after every turn), and measures NMM CDC vs NMM CDC+grouped vs raw vs per-snapshot zstd-3.
"""
import argparse, json, os, subprocess, tempfile, time
import zstandard as zstd


def extract_prefixes(traj_dir, max_files=60, max_steps=16):
    """Return list of (traj_key, [prefix_bytes_step1, ..., prefix_bytes_stepT])."""
    files = []
    for root, _, fs in os.walk(traj_dir):
        for f in sorted(fs):
            if f.endswith(".jsonl") or f.endswith(".json"):
                files.append(os.path.join(root, f))
    files.sort()
    out = []
    for p in files:
        if len(out) >= max_files:
            break
        raw = open(p, "rb").read()
        lines = raw.splitlines(keepends=True)
        if len(lines) < 8:
            continue
        step_sz = max(1, len(lines) // max_steps)
        prefixes = []
        for end in range(step_sz, len(lines) + 1, step_sz):
            prefixes.append(b"".join(lines[:end]))
        if prefixes[-1] != raw:
            prefixes.append(raw)
        out.append((os.path.relpath(p, traj_dir), prefixes[:max_steps]))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--nmm", default="./target/release/nmm")
    ap.add_argument("--data", default="bench-data/trajectories")
    ap.add_argument("--out", default="bench-results/p1.1/traj-incremental.json")
    args = ap.parse_args()

    trajs = extract_prefixes(args.data, max_files=80, max_steps=16)
    total_snaps = sum(len(ps) for _, ps in trajs)
    logical_bytes = sum(len(b) for _, ps in trajs for b in ps)
    final_bytes = sum(len(ps[-1]) for _, ps in trajs)

    # Baseline: per-snapshot zstd-3 (no cross-step dedup)
    cctx = zstd.ZstdCompressor(level=3)
    t0 = time.perf_counter()
    zstd_bytes = sum(len(cctx.compress(b)) for _, ps in trajs for b in ps)
    zstd_s = time.perf_counter() - t0

    # Prepare versioned directory layout (v000, v001, ..., v015) for nmm bench ingest --versions
    max_t = max(len(ps) for _, ps in trajs)
    with tempfile.TemporaryDirectory(prefix="nmm-inc-") as td:
        vroot = os.path.join(td, "versions")
        for step in range(max_t):
            sdir = os.path.join(vroot, f"step_{step:03d}")
            os.makedirs(sdir, exist_ok=True)
            for key, ps in trajs:
                idx = min(step, len(ps) - 1)
                dst = os.path.join(sdir, key)
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                with open(dst, "wb") as f:
                    f.write(ps[idx])

        results = {
            "trajectories": len(trajs),
            "steps_per_trajectory": max_t,
            "total_snapshots": total_snaps,
            "logical_bytes_all_snapshots": logical_bytes,
            "final_state_bytes": final_bytes,
            "per_snapshot_zstd3": {
                "physical_bytes": zstd_bytes,
                "ratio": round(logical_bytes / zstd_bytes, 2),
                "elapsed_s": round(zstd_s, 3),
            },
            "nmm": {},
        }

        for label, gb, lvl in [("cdc_64k_zstd3", 0, 3), ("cdc_grouped_4m_zstd9", 4 << 20, 9)]:
            st = os.path.join(td, f"store-{label}")
            cmd = [
                args.nmm, "bench", "ingest", vroot,
                "--store", st, "--versions",
                "--zstd-level", str(lvl), "--group-bytes", str(gb),
            ]
            out = subprocess.check_output(cmd, text=True)
            j = json.loads(out)
            phys = j["stats"]["physical_bytes"]
            results["nmm"][label] = {
                "physical_bytes": phys,
                "input_over_physical": round(j["hypothesis_2GiB_to_120MiB"]["input_over_physical"], 2),
                "store_total_ratio": round(j["stats"]["total_ratio"], 2),
                "dedup_ratio": round(j["stats"]["dedup_ratio"], 2),
                "compression_ratio": round(j["stats"]["compression_ratio"], 2),
                "ingest_MBps": round(j["ingest"]["MBps"], 1),
                "random_read_p95_ms": round(j["random_object_read"]["latency"]["p95_ms"], 3),
                "verify_errors": j["verify"]["errors"],
                "byte_mismatches": j["byte_for_byte"]["mismatches"],
            }

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    with open(args.out, "w") as f:
        json.dump(results, f, indent=2)
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
