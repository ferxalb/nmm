#!/usr/bin/env python3
"""NMM-01 W2: Portable concurrent group-commit benchmark (macOS + Linux).

Usage:
  group_bench.py --bin BIN --store STORE --clients 12 --size 4096 --dur 10 --label base --rep 0
"""
import argparse, http.client, json, os, random, signal, socket, subprocess, threading, time
from write_guard import free_port, proc_stats, pct, parse_metrics


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--store", required=True)
    ap.add_argument("--clients", type=int, default=12)
    ap.add_argument("--size", type=int, default=4096)
    ap.add_argument("--dur", type=float, default=10.0)
    ap.add_argument("--label", required=True)
    ap.add_argument("--rep", type=int, default=0)
    a = ap.parse_args()

    subprocess.run(["rm", "-rf", a.store], check=True)
    subprocess.run([a.bin, "init", "--store", a.store], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    port = free_port()
    srv = subprocess.Popen(
        [a.bin, "serve", "--store", a.store, "--listen", f"127.0.0.1:{port}", "--threads", str(a.clients + 4)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    t0 = time.time()
    while True:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
            c.request("GET", "/healthz")
            c.getresponse().read()
            c.close()
            break
        except OSError:
            if time.time() - t0 > 30:
                srv.kill()
                raise SystemExit("no server")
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

    _, cpu0, wb0, _ = proc_stats(srv.pid)
    lat, groups, errors = [], [], [0]
    lock = threading.Lock()
    start = time.perf_counter()

    def client(i):
        r = random.Random(1000 + i)
        # Pre-generate 64 rotating bodies per client to reduce client CPU
        bodies = [r.randbytes(a.size) for _ in range(64)]
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
        n = 0
        mine, gs = [], []
        while time.perf_counter() - start < a.dur:
            body = bodies[n & 63]
            ts = time.perf_counter()
            conn.request("PUT", f"/v1/objects/g/c{i}-{n}", body)
            resp = conn.getresponse()
            b = resp.read()
            dt = (time.perf_counter() - ts) * 1e3
            if resp.status != 200:
                with lock:
                    errors[0] += 1
                continue
            mine.append(dt)
            gs.append(json.loads(b)["group_size"])
            n += 1
        conn.close()
        with lock:
            lat.extend(mine)
            groups.extend(gs)

    ths = [threading.Thread(target=client, args=(i,)) for i in range(a.clients)]
    for t in ths:
        t.start()
    for t in ths:
        t.join()
    wall = time.perf_counter() - start

    stop_sample.set()
    sth.join(timeout=2)
    rss1, cpu1, wb1, _ = proc_stats(srv.pid)
    peak_rss[0] = max(peak_rss[0], rss1)

    srv.send_signal(signal.SIGTERM)
    srv.wait(timeout=120)

    print(json.dumps({
        "rep": a.rep,
        "label": a.label,
        "clients": a.clients,
        "size": a.size,
        "dur_s": round(wall, 3),
        "puts": len(lat),
        "errors": errors[0],
        "puts_per_s": round(len(lat) / wall, 2),
        "lat_p50_ms": round(pct(lat, 50), 4),
        "lat_p95_ms": round(pct(lat, 95), 4),
        "lat_p99_ms": round(pct(lat, 99), 4),
        "mean_group_size": round(sum(groups) / max(1, len(groups)), 2),
        "server_cpu_s": round(max(0.0, cpu1 - cpu0), 3),
        "peak_rss_kib": peak_rss[0],
        "write_bytes_per_put": round((wb1 - wb0) / max(1, len(lat)), 1) if (wb0 is not None and wb1 is not None) else None,
    }))


if __name__ == "__main__":
    main()
