#!/usr/bin/env python3
"""Storage I/O characterization for Phase 1.4 P1-B, next to `fio.sh`. fio measures the device.
This probe measures the syscall sequences NMM's commit path performs, which fio cannot express
(link-based and rename-based publication with directory fsync). Each test reports a latency
distribution or a throughput.

  seq_write      1 MiB writes to one file, fsync at the end (segment write)
  append_fsync   4 KiB append + fdatasync, repeated (side-log / small-commit durability cost)
  publish        create tmp + write 4 KiB + fsync + link(tmp, final) + unlink(tmp) + fsync(dir)
                 (manifest publication via create_if_absent)
  rename_publish create tmp + write 4 KiB + fsync + rename + fsync(dir) (put_file, checkpoints)
  rand_read_4k   cold 4 KiB preads (posix_fadvise DONTNEED first) over a 1 GiB file
  rand_read_warm the same reads again, with the file in the page cache

Usage: ioprobe.py --dir DIR --out OUT.json [--reps 5]
"""
import argparse, json, os, random, statistics, time


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100 * len(xs)))]


def summ(xs):
    return {"n": len(xs), "mean_us": round(statistics.mean(xs), 1), "p50_us": round(pct(xs, 50), 1),
            "p95_us": round(pct(xs, 95), 1), "p99_us": round(pct(xs, 99), 1), "max_us": round(max(xs), 1)}


def fsync_dir(d):
    fd = os.open(d, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def seq_write(d, mib):
    p = os.path.join(d, "seq.bin"); buf = os.urandom(1 << 20)
    t = time.perf_counter()
    with open(p, "wb", buffering=0) as f:
        for _ in range(mib):
            f.write(buf)
        os.fsync(f.fileno())
    dt = time.perf_counter() - t
    return {"mib": mib, "seconds": round(dt, 3), "mib_per_s": round(mib / dt, 1)}, p


def append_fsync(d, n):
    p = os.path.join(d, "append.log"); buf = os.urandom(4096); lat = []
    fd = os.open(p, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_TRUNC, 0o644)
    try:
        for _ in range(n):
            t = time.perf_counter(); os.write(fd, buf); os.fdatasync(fd); lat.append((time.perf_counter() - t) * 1e6)
    finally:
        os.close(fd)
    os.unlink(p)
    return summ(lat)


def publish(d, n, rename):
    sub = os.path.join(d, "pub"); os.makedirs(sub, exist_ok=True); buf = os.urandom(4096); lat = []
    for i in range(n):
        t = time.perf_counter()
        tmp = os.path.join(sub, f".tmp{i}"); fin = os.path.join(sub, f"m{i:08d}")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
        os.write(fd, buf); os.fsync(fd); os.close(fd)
        if rename:
            os.rename(tmp, fin)
        else:
            os.link(tmp, fin); os.unlink(tmp)
        fsync_dir(sub)
        lat.append((time.perf_counter() - t) * 1e6)
    for f in os.listdir(sub):
        os.unlink(os.path.join(sub, f))
    os.rmdir(sub)
    return summ(lat)


def rand_read(p, n, cold, seed):
    size = os.path.getsize(p); r = random.Random(seed); lat = []
    fd = os.open(p, os.O_RDONLY)
    try:
        if cold:
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        offs = [r.randrange(size // 4096) * 4096 for _ in range(n)]
        for o in offs:
            t = time.perf_counter(); os.pread(fd, 4096, o); lat.append((time.perf_counter() - t) * 1e6)
    finally:
        os.close(fd)
    return summ(lat)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--reps", type=int, default=5); ap.add_argument("--mib", type=int, default=1024)
    a = ap.parse_args()
    os.makedirs(a.dir, exist_ok=True)
    st = os.statvfs(a.dir)
    reps = []
    for i in range(a.reps):
        sw, p = seq_write(a.dir, a.mib)
        rep = {"rep": i + 1, "seq_write": sw,
               "append_fsync": append_fsync(a.dir, 1000),
               "publish_link": publish(a.dir, 300, False),
               "publish_rename": publish(a.dir, 300, True),
               "rand_read_4k_cold": rand_read(p, 2000, True, i),
               "rand_read_4k_warm": rand_read(p, 2000, False, i)}
        os.unlink(p)
        reps.append(rep); print(json.dumps(rep), flush=True)
    out = {"dir": a.dir, "fs_block": st.f_bsize, "uname": os.uname()._asdict() if hasattr(os.uname(), "_asdict") else list(os.uname()), "reps": reps}
    json.dump(out, open(a.out, "w"), indent=1)


main()
