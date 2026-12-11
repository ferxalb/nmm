#!/usr/bin/env python3
"""
Phase 1.1 Competitive Storage Evaluation (Workstream A).
Compares NMM against Git packed history, Restic, BorgBackup, raw filesystem,
and equivalent Zstandard configurations on identical real datasets.

Explicitly documents functional / durability / encryption differences between systems.
"""
import argparse, hashlib, json, os, shutil, subprocess, sys, tempfile, time


def dir_size(path):
    total = 0
    for r, _, fs in os.walk(path):
        for f in fs:
            p = os.path.join(r, f)
            if not os.path.islink(p):
                total += os.path.getsize(p)
    return total


def count_files(path):
    n = 0
    b = 0
    for r, _, fs in os.walk(path):
        for f in fs:
            p = os.path.join(r, f)
            if not os.path.islink(p):
                n += 1
                b += os.path.getsize(p)
    return n, b


def run_cmd(cmd, cwd=None, env=None):
    t0 = time.perf_counter()
    e = os.environ.copy()
    if env:
        e.update(env)
    p = subprocess.run(cmd, cwd=cwd, env=e, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    dt = time.perf_counter() - t0
    if p.returncode != 0:
        raise RuntimeError(f"cmd failed ({p.returncode}): {cmd}\nstdout: {p.stdout[-500:]}\nstderr: {p.stderr[-500:]}")
    return dt, p.stdout, p.stderr


def bench_nmm(nmm_bin, input_dir, versions=False, group_bytes=0, zstd_level=3, extra_args=None):
    with tempfile.TemporaryDirectory(prefix="nmm-comp-") as td:
        store = os.path.join(td, "store")
        cmd = [
            nmm_bin, "bench", "ingest", input_dir,
            "--store", store,
            "--zstd-level", str(zstd_level),
            "--group-bytes", str(group_bytes),
        ]
        if versions:
            cmd.append("--versions")
        if extra_args:
            cmd.extend(extra_args)
        dt, out, _ = run_cmd(cmd)
        j = json.loads(out)
        st = j["stats"]
        ing = j["ingest"]
        return {
            "logical_bytes_input": int(round(j["hypothesis_2GiB_to_120MiB"]["input_GiB"] * (1 << 30))),
            "logical_bytes_store": st["logical_bytes_all_versions"],
            "physical_bytes": st["physical_bytes"],
            "stored_chunk_bytes": st.get("stored_chunk_bytes", 0),
            "metadata_bytes": st["physical_bytes"] - st.get("stored_chunk_bytes", 0),
            "dedup_ratio": round(st["dedup_ratio"], 2),
            "compression_ratio": round(st["compression_ratio"], 2),
            "input_over_physical": round(j["hypothesis_2GiB_to_120MiB"]["input_over_physical"], 2),
            "total_ratio": round(st["total_ratio"], 2),
            "ingest_s": round(ing["elapsed_s"], 3),
            "ingest_MBps": round(ing["MBps"], 1),
            "peak_rss_mib": round(ing["peak_rss_kib"] / 1024.0, 1),
            "verify_errors": j["verify"]["errors"],
            "byte_mismatches": j["byte_for_byte"]["mismatches"],
            "reconstruct_warm_MBps": round(j["reconstruct"]["runs"]["warm_verify"]["MBps"], 1),
        }


def bench_git_history(history_dir, logical_bytes):
    """Ingest each snapshot subdirectory as a Git commit, measure before and after git gc."""
    snaps = sorted(
        os.path.join(history_dir, d)
        for d in os.listdir(history_dir)
        if os.path.isdir(os.path.join(history_dir, d))
    )
    with tempfile.TemporaryDirectory(prefix="git-comp-") as td:
        repo = os.path.join(td, "repo")
        os.makedirs(repo)
        env = {
            "GIT_AUTHOR_NAME": "bench",
            "GIT_AUTHOR_EMAIL": "bench@local",
            "GIT_COMMITTER_NAME": "bench",
            "GIT_COMMITTER_EMAIL": "bench@local",
        }
        run_cmd(["git", "init", "-q"], cwd=repo, env=env)
        t0 = time.perf_counter()
        for idx, snap in enumerate(snaps):
            # Clear worktree except .git
            for item in os.listdir(repo):
                if item == ".git":
                    continue
                p = os.path.join(repo, item)
                if os.path.isdir(p):
                    shutil.rmtree(p)
                else:
                    os.unlink(p)
            shutil.copytree(snap, repo, dirs_exist_ok=True)
            run_cmd(["git", "add", "-A"], cwd=repo, env=env)
            run_cmd(["git", "commit", "-q", "--allow-empty", "-m", f"snap {idx}"], cwd=repo, env=env)
        commit_dt = time.perf_counter() - t0
        pre_gc_bytes = dir_size(os.path.join(repo, ".git"))

        gc_dt, _, _ = run_cmd(["git", "gc", "-q"], cwd=repo, env=env)
        post_gc_bytes = dir_size(os.path.join(repo, ".git"))

        agg_dt, _, _ = run_cmd(["git", "gc", "--aggressive", "-q"], cwd=repo, env=env)
        post_agg_bytes = dir_size(os.path.join(repo, ".git"))

        return {
            "logical_bytes": logical_bytes,
            "snapshots": len(snaps),
            "pre_gc_bytes": pre_gc_bytes,
            "pre_gc_ratio": round(logical_bytes / max(1, pre_gc_bytes), 2),
            "commit_s": round(commit_dt, 2),
            "commit_MBps": round(logical_bytes / max(1e-6, commit_dt) / 1e6, 1),
            "post_gc_bytes": post_gc_bytes,
            "post_gc_ratio": round(logical_bytes / max(1, post_gc_bytes), 2),
            "gc_s": round(gc_dt, 2),
            "post_gc_aggressive_bytes": post_agg_bytes,
            "post_gc_aggressive_ratio": round(logical_bytes / max(1, post_agg_bytes), 2),
            "gc_aggressive_s": round(agg_dt, 2),
            "notes": "Git zlib + OFS_DELTA chains (depth 50); includes working-tree copy overhead during commit loop",
        }


def bench_restic(input_dir, logical_bytes, versions=False, compression="auto"):
    with tempfile.TemporaryDirectory(prefix="restic-comp-") as td:
        repo = os.path.join(td, "repo")
        cache = os.path.join(td, "cache")
        env = {"RESTIC_PASSWORD": "bench-password", "RESTIC_CACHE_DIR": cache}
        run_cmd(["restic", "-r", repo, "init", "--repository-version", "2"], env=env)
        t0 = time.perf_counter()
        if versions:
            snaps = sorted(
                os.path.join(input_dir, d)
                for d in os.listdir(input_dir)
                if os.path.isdir(os.path.join(input_dir, d))
            )
            # Use a stable staging path so restic tracks the same paths across snapshots
            stage = os.path.join(td, "stage")
            for snap in snaps:
                if os.path.exists(stage):
                    shutil.rmtree(stage)
                shutil.copytree(snap, stage)
                run_cmd(["restic", "-r", repo, "backup", "--compression", compression, "--no-scan", stage], env=env)
        else:
            run_cmd(["restic", "-r", repo, "backup", "--compression", compression, "--no-scan", input_dir], env=env)
        dt = time.perf_counter() - t0
        phys = dir_size(repo)
        return {
            "logical_bytes": logical_bytes,
            "physical_bytes": phys,
            "total_ratio": round(logical_bytes / max(1, phys), 2),
            "ingest_s": round(dt, 2),
            "ingest_MBps": round(logical_bytes / max(1e-6, dt) / 1e6, 1),
            "compression": compression,
            "notes": "Restic v2: mandatory AES-256-CTR + Poly1305 encryption, Rabin CDC (avg 1 MiB, min 512 KiB)",
        }


def bench_borg(input_dir, logical_bytes, versions=False, compression="zstd,3"):
    with tempfile.TemporaryDirectory(prefix="borg-comp-") as td:
        repo = os.path.join(td, "repo")
        env = {
            "BORG_BASE_DIR": td,
            "BORG_UNKNOWN_UNENCRYPTED_REPO_ACCESS_IS_OK": "yes",
            "BORG_RELOCATED_REPO_ACCESS_IS_OK": "yes",
        }
        run_cmd(["borg", "init", "-e", "none", repo], env=env)
        t0 = time.perf_counter()
        if versions:
            snaps = sorted(
                os.path.join(input_dir, d)
                for d in os.listdir(input_dir)
                if os.path.isdir(os.path.join(input_dir, d))
            )
            stage = os.path.join(td, "stage")
            for idx, snap in enumerate(snaps):
                if os.path.exists(stage):
                    shutil.rmtree(stage)
                shutil.copytree(snap, stage)
                run_cmd(["borg", "create", "-C", compression, f"{repo}::s{idx:04d}", stage], env=env)
        else:
            run_cmd(["borg", "create", "-C", compression, f"{repo}::s0", input_dir], env=env)
        dt = time.perf_counter() - t0
        phys = dir_size(repo)
        return {
            "logical_bytes": logical_bytes,
            "physical_bytes": phys,
            "total_ratio": round(logical_bytes / max(1, phys), 2),
            "ingest_s": round(dt, 2),
            "ingest_MBps": round(logical_bytes / max(1e-6, dt) / 1e6, 1),
            "compression": compression,
            "notes": "Borg 1.2.8: -e none (unencrypted for apples-to-apples), Buzhash CDC (avg 2 MiB, min 512 KiB)",
        }


def bench_tar_zstd(input_dir, logical_bytes, level=3, long_flag=False):
    with tempfile.TemporaryDirectory(prefix="zstd-comp-") as td:
        out_file = os.path.join(td, "out.tar.zst")
        zcmd = ["zstd", f"-{level}", "-T2", "-q", "-o", out_file]
        if long_flag:
            zcmd.insert(2, "--long=27")
        t0 = time.perf_counter()
        p1 = subprocess.Popen(["tar", "-cf", "-", "-C", input_dir, "."], stdout=subprocess.PIPE)
        p2 = subprocess.Popen(zcmd, stdin=p1.stdout, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        p1.stdout.close()
        _, err = p2.communicate()
        p1.wait()
        dt = time.perf_counter() - t0
        if p2.returncode != 0:
            raise RuntimeError(f"zstd failed: {err.decode()}")
        phys = os.path.getsize(out_file)
        return {
            "logical_bytes": logical_bytes,
            "physical_bytes": phys,
            "total_ratio": round(logical_bytes / max(1, phys), 2),
            "ingest_s": round(dt, 2),
            "ingest_MBps": round(logical_bytes / max(1e-6, dt) / 1e6, 1),
            "notes": f"tar | zstd -{level}{' --long=27' if long_flag else ''}: NO random access, NO dedup/versioning/metadata index",
        }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--nmm", default="./target/release/nmm")
    ap.add_argument("--history", default="bench-data/history")
    ap.add_argument("--trajectories", default="bench-data/trajectories")
    ap.add_argument("--source", default="bench-data/source")
    ap.add_argument("--out", default="bench-results/p1.1/competitive-storage.json")
    args = ap.parse_args()

    out = {"datasets": {}}

    # 1. Repository history (65 snapshots of tantivy, 2.1 GB)
    if os.path.isdir(args.history):
        nf, lb = count_files(args.history)
        print(f"\n=== Dataset: history ({nf} files, {lb/1e6:.1f} MB) ===", flush=True)
        d = {"files": nf, "logical_bytes": lb, "systems": {}}
        d["systems"]["nmm_default"] = bench_nmm(args.nmm, args.history, versions=True, group_bytes=0, zstd_level=3)
        print("  nmm_default:", d["systems"]["nmm_default"]["total_ratio"], "x @", d["systems"]["nmm_default"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["nmm_grouped_4m_l9"] = bench_nmm(args.nmm, args.history, versions=True, group_bytes=4 << 20, zstd_level=9)
        print("  nmm_grouped_4m_l9:", d["systems"]["nmm_grouped_4m_l9"]["total_ratio"], "x @", d["systems"]["nmm_grouped_4m_l9"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["git_packed"] = bench_git_history(args.history, lb)
        print("  git_packed (gc / agg):", d["systems"]["git_packed"]["post_gc_ratio"], "x /", d["systems"]["git_packed"]["post_gc_aggressive_ratio"], "x", flush=True)
        d["systems"]["restic_auto"] = bench_restic(args.history, lb, versions=True, compression="auto")
        print("  restic_auto:", d["systems"]["restic_auto"]["total_ratio"], "x @", d["systems"]["restic_auto"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["borg_zstd3"] = bench_borg(args.history, lb, versions=True, compression="zstd,3")
        print("  borg_zstd3:", d["systems"]["borg_zstd3"]["total_ratio"], "x @", d["systems"]["borg_zstd3"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["tar_zstd3_long27"] = bench_tar_zstd(args.history, lb, level=3, long_flag=True)
        print("  tar_zstd3_long27:", d["systems"]["tar_zstd3_long27"]["total_ratio"], "x", flush=True)
        out["datasets"]["history"] = d

    # 2. Real SWE-agent trajectories (871 MB, 13,340 files)
    if os.path.isdir(args.trajectories):
        nf, lb = count_files(args.trajectories)
        print(f"\n=== Dataset: trajectories ({nf} files, {lb/1e6:.1f} MB) ===", flush=True)
        d = {"files": nf, "logical_bytes": lb, "systems": {}}
        d["systems"]["nmm_default"] = bench_nmm(args.nmm, args.trajectories, versions=False, group_bytes=0, zstd_level=3)
        print("  nmm_default:", d["systems"]["nmm_default"]["total_ratio"], "x @", d["systems"]["nmm_default"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["nmm_grouped_4m_l9"] = bench_nmm(args.nmm, args.trajectories, versions=False, group_bytes=4 << 20, zstd_level=9)
        print("  nmm_grouped_4m_l9:", d["systems"]["nmm_grouped_4m_l9"]["total_ratio"], "x @", d["systems"]["nmm_grouped_4m_l9"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["restic_auto"] = bench_restic(args.trajectories, lb, versions=False, compression="auto")
        print("  restic_auto:", d["systems"]["restic_auto"]["total_ratio"], "x @", d["systems"]["restic_auto"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["borg_zstd3"] = bench_borg(args.trajectories, lb, versions=False, compression="zstd,3")
        print("  borg_zstd3:", d["systems"]["borg_zstd3"]["total_ratio"], "x @", d["systems"]["borg_zstd3"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["borg_zstd9"] = bench_borg(args.trajectories, lb, versions=False, compression="zstd,9")
        print("  borg_zstd9:", d["systems"]["borg_zstd9"]["total_ratio"], "x @", d["systems"]["borg_zstd9"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["tar_zstd3_long27"] = bench_tar_zstd(args.trajectories, lb, level=3, long_flag=True)
        print("  tar_zstd3_long27:", d["systems"]["tar_zstd3_long27"]["total_ratio"], "x", flush=True)
        out["datasets"]["trajectories"] = d

    # 3. Real Rust crate sources (480 MB)
    if os.path.isdir(args.source):
        nf, lb = count_files(args.source)
        print(f"\n=== Dataset: source ({nf} files, {lb/1e6:.1f} MB) ===", flush=True)
        d = {"files": nf, "logical_bytes": lb, "systems": {}}
        d["systems"]["nmm_default"] = bench_nmm(args.nmm, args.source, versions=False, group_bytes=0, zstd_level=3)
        print("  nmm_default:", d["systems"]["nmm_default"]["total_ratio"], "x @", d["systems"]["nmm_default"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["nmm_grouped_4m_l9"] = bench_nmm(args.nmm, args.source, versions=False, group_bytes=4 << 20, zstd_level=9)
        print("  nmm_grouped_4m_l9:", d["systems"]["nmm_grouped_4m_l9"]["total_ratio"], "x @", d["systems"]["nmm_grouped_4m_l9"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["restic_auto"] = bench_restic(args.source, lb, versions=False, compression="auto")
        print("  restic_auto:", d["systems"]["restic_auto"]["total_ratio"], "x @", d["systems"]["restic_auto"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["borg_zstd3"] = bench_borg(args.source, lb, versions=False, compression="zstd,3")
        print("  borg_zstd3:", d["systems"]["borg_zstd3"]["total_ratio"], "x @", d["systems"]["borg_zstd3"]["ingest_MBps"], "MB/s", flush=True)
        d["systems"]["tar_zstd3_long27"] = bench_tar_zstd(args.source, lb, level=3, long_flag=True)
        print("  tar_zstd3_long27:", d["systems"]["tar_zstd3_long27"]["total_ratio"], "x", flush=True)
        out["datasets"]["source"] = d

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    json.dump(out, open(args.out, "w"), indent=2)
    print(f"\nSaved {args.out}")


if __name__ == "__main__":
    main()
