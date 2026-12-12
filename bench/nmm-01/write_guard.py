#!/usr/bin/env python3
"""NMM-01 W1: Sequential small-PUT write latency & resource attribution benchmark (CL-GUARD / G-WP99 analog).

Portable across macOS (Darwin) and Linux. Drives N sequential PUTs of `size` bytes over a single
keep-alive HTTP connection (group_size = 1, worst case for per-commit overhead), collecting:
- p50, p95, p99, p99.9, max latency (ms) and commits/s
- slowest-1% request attribution (fraction occurring near merge/maint intervals, tail ratio)
- server CPU time (user+sys via ps/proc) and peak RSS (KiB sampled during run + at end)
- /metrics phase timers, write-wait, writer-maint, io_write_bytes_total, store/merge/gc metrics
- final on-disk tree footprint (manifest, seg, ckpt, other)

Usage:
  write_guard.py --bin BIN --store STORE --n 2000 --size 4096 --settle 2 --label base [--seed 42] [-- ...serve args]
"""
import argparse, http.client, json, os, platform, random, signal, socket, subprocess, sys, threading, time


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def proc_stats(pid):
    """Return (rss_kib, cpu_s, write_bytes_or_none, wchar_or_none)."""
    rss_kib = 0
    cpu_s = 0.0
    wb = None
    wc = None
    if platform.system() == "Linux":
        try:
            with open(f"/proc/{pid}/status") as f:
                for line in f:
                    if line.startswith("VmRSS:"):
                        rss_kib = int(line.split()[1])
        except OSError:
            pass
        try:
            with open(f"/proc/{pid}/io") as f:
                for line in f:
                    k, v = line.split(":")
                    if k.strip() == "write_bytes":
                        wb = int(v)
                    elif k.strip() == "wchar":
                        wc = int(v)
        except OSError:
            pass
    try:
        out = subprocess.check_output(["ps", "-o", "rss=,time=", "-p", str(pid)], text=True).strip()
        if out:
            parts = out.split()
            rss_kib = max(rss_kib, int(parts[0]))
            # time format: [dd-]hh:mm:ss or mm:ss.cc
            t = parts[1]
            if "-" in t:
                days, t = t.split("-", 1)
                cpu_s += int(days) * 86400.0
            segs = t.split(":")
            if len(segs) == 3:
                cpu_s += int(segs[0]) * 3600 + int(segs[1]) * 60 + float(segs[2])
            elif len(segs) == 2:
                cpu_s += int(segs[0]) * 60 + float(segs[1])
            else:
                cpu_s += float(segs[0])
    except Exception:
        pass
    return rss_kib, cpu_s, wb, wc


def tree_bytes(root):
    out = {"manifest": [0, 0], "seg": [0, 0], "ckpt": [0, 0], "other": [0, 0]}
    for dp, _, fs in os.walk(root):
        rel = os.path.relpath(dp, root).split(os.sep)[0]
        k = rel if rel in out else "other"
        for f in fs:
            try:
                out[k][0] += 1
                out[k][1] += os.path.getsize(os.path.join(dp, f))
            except FileNotFoundError:
                pass
    return {k: {"files": v[0], "bytes": v[1]} for k, v in out.items()}


def pct(xs, p):
    if not xs:
        return 0.0
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100.0 * len(xs)))]


def parse_metrics(text):
    m = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        k, _, v = line.partition(" ")
        try:
            m[k] = float(v)
        except ValueError:
            pass
    return m


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--store", required=True)
    ap.add_argument("--n", type=int, default=2000)
    ap.add_argument("--size", type=int, default=4096)
    ap.add_argument("--settle", type=float, default=1.0)
    ap.add_argument("--label", required=True)
    ap.add_argument("--rep", type=int, default=0)
    ap.add_argument("--seed", type=int, default=20261212)
    ap.add_argument("--compressible", action="store_true", help="Use compressible text payloads instead of random bytes")
    ap.add_argument("extra", nargs="*")
    a = ap.parse_args()

    subprocess.run(["rm", "-rf", a.store], check=True)
    subprocess.run([a.bin, "init", "--store", a.store], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    port = free_port()
    log = open(a.store + ".serve.log", "w")
    srv = subprocess.Popen(
        [a.bin, "serve", "--store", a.store, "--listen", f"127.0.0.1:{port}", *a.extra],
        stdout=log,
        stderr=log,
    )

    t0 = time.time()
    while True:
        if srv.poll() is not None:
            raise SystemExit(f"server exited early with {srv.returncode}")
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/healthz")
            if c.getresponse().status == 200:
                c.close()
                break
        except OSError:
            pass
        if time.time() - t0 > 60:
            srv.kill()
            raise SystemExit("server did not start")
        time.sleep(0.05)

    peak_rss = [0]
    stop_sample = threading.Event()

    def sampler():
        while not stop_sample.is_set():
            r, _, _, _ = proc_stats(srv.pid)
            if r > peak_rss[0]:
                peak_rss[0] = r
            stop_sample.wait(0.1)

    sth = threading.Thread(target=sampler, daemon=True)
    sth.start()

    _, cpu0, wb0, wc0 = proc_stats(srv.pid)
    rng = random.Random(a.seed)
    # Pre-generate payloads to isolate server latency from client RNG cost
    if a.compressible:
        base_txt = (b"agent memory session record alpha bravo charlie delta echo foxtrot\n" * ((a.size // 67) + 2))[:a.size]
        payloads = [f"{i:08d}".encode() + base_txt[8:] for i in range(a.n)]
    else:
        payloads = [rng.randbytes(a.size) for _ in range(a.n)]

    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    lat = []
    errors = 0
    t_start = time.perf_counter()
    for i in range(a.n):
        body = payloads[i]
        ts = time.perf_counter()
        conn.request("PUT", f"/v1/objects/ns/k{i:07d}", body=body)
        r = conn.getresponse()
        r.read()
        lat.append(time.perf_counter() - ts)
        if r.status != 200:
            errors += 1
    wall = time.perf_counter() - t_start

    if a.settle > 0:
        time.sleep(a.settle)

    metrics = {}
    try:
        conn.request("GET", "/metrics")
        metrics = parse_metrics(conn.getresponse().read().decode())
    except OSError:
        pass
    conn.close()

    stop_sample.set()
    sth.join(timeout=2)
    rss1, cpu1, wb1, wc1 = proc_stats(srv.pid)
    peak_rss[0] = max(peak_rss[0], rss1)

    srv.send_signal(signal.SIGTERM)
    srv.wait(timeout=120)
    log.close()

    tb = tree_bytes(a.store)
    p50 = pct(lat, 50) * 1e3
    p95 = pct(lat, 95) * 1e3
    p99 = pct(lat, 99) * 1e3
    p999 = pct(lat, 99.9) * 1e3
    lat_max = max(lat) * 1e3 if lat else 0.0

    # Attribute slowest 1% indices (e.g. near every 32-commit merge boundary)
    sorted_idx = sorted(range(len(lat)), key=lambda idx: lat[idx], reverse=True)
    top1_count = max(1, len(lat) // 100)
    top1_indices = sorted_idx[:top1_count]
    near_merge_cadence = sum(1 for idx in top1_indices if (idx % 32) in (0, 1, 2, 30, 31))

    res = {
        "rep": a.rep,
        "label": a.label,
        "bin": a.bin,
        "n": a.n,
        "size": a.size,
        "compressible": a.compressible,
        "errors": errors,
        "wall_s": round(wall, 4),
        "commits_per_s": round(a.n / wall, 2),
        "lat_p50_ms": round(p50, 4),
        "lat_p95_ms": round(p95, 4),
        "lat_p99_ms": round(p99, 4),
        "lat_p999_ms": round(p999, 4),
        "lat_max_ms": round(lat_max, 4),
        "server_cpu_s": round(max(0.0, cpu1 - cpu0), 3),
        "peak_rss_kib": peak_rss[0],
        "end_rss_kib": rss1,
        "write_bytes": (wb1 - wb0) if (wb0 is not None and wb1 is not None) else None,
        "wchar": (wc1 - wc0) if (wc0 is not None and wc1 is not None) else None,
        "payload_bytes": a.n * a.size,
        "disk": tb,
        "disk_total_bytes": sum(v["bytes"] for v in tb.values()),
        "top1_near_merge32_frac": round(near_merge_cadence / top1_count, 3),
        "metrics": {
            k: v
            for k, v in metrics.items()
            if k.startswith((
                "nmm_commit",
                "nmm_write_wait",
                "nmm_writer_maint",
                "nmm_store_",
                "nmm_merge",
                "nmm_gc_",
                "nmm_maintenance",
                "nmm_checkpoints",
                "nmm_phase_seconds_sum",
                "nmm_phase_max_seconds",
                "nmm_io_write_bytes_total",
            ))
        },
    }
    print(json.dumps(res))


if __name__ == "__main__":
    main()
