#!/usr/bin/env python3
"""Phase 1.5 R-9: sustained-write amplification of `nmm serve`, one binary per run.

One client issues N sequential PUTs of `size` random bytes over one keep-alive connection, so
every PUT is its own group commit (the worst case for per-commit metadata). At the end the
server is stopped with SIGTERM after `settle` seconds, and the run reports:

- bytes the server process caused to be written to storage (/proc/<pid>/io write_bytes) and
  the bytes it passed to write() (wchar),
- the store's final on-disk footprint, split into manifests, segments and the rest,
- commits/s and PUT latency percentiles.

Usage: r9_sustained.py BIN STORE N SIZE SETTLE_S LABEL [extra serve args...]
Prints one JSON object.
"""
import http.client, json, os, signal, socket, subprocess, sys, time


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def io_of(pid):
    d = {}
    with open(f"/proc/{pid}/io") as f:
        for line in f:
            k, v = line.split(":")
            d[k.strip()] = int(v)
    return d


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
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100 * len(xs)))]


def main():
    binp, store, n, size, settle, label = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5]), sys.argv[6]
    extra = sys.argv[7:]
    subprocess.run(["rm", "-rf", store], check=True)
    subprocess.run([binp, "init", "--store", store], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    port = free_port()
    log = open(store + ".serve.log", "w")
    p = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", *extra], stdout=log, stderr=log)
    t0 = time.time()
    while True:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/healthz")
            if c.getresponse().status == 200:
                break
        except OSError:
            pass
        if time.time() - t0 > 60:
            raise SystemExit("server did not start")
        time.sleep(0.05)
    io0 = io_of(p.pid)
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    lat = []
    errors = 0
    t_start = time.time()
    for i in range(n):
        body = os.urandom(size)
        t = time.perf_counter()
        conn.request("PUT", f"/v1/objects/ns/k{i:07d}", body=body)
        r = conn.getresponse()
        r.read()
        lat.append(time.perf_counter() - t)
        if r.status != 200:
            errors += 1
    wall = time.time() - t_start
    time.sleep(settle)
    metrics = {}
    try:
        conn.request("GET", "/metrics")
        for line in conn.getresponse().read().decode().splitlines():
            k, _, v = line.partition(" ")
            try:
                metrics[k] = float(v)
            except ValueError:
                pass
    except OSError:
        pass
    io1 = io_of(p.pid)
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=120)
    tb = tree_bytes(store)
    res = {
        "label": label,
        "bin": binp,
        "n": n,
        "size": size,
        "errors": errors,
        "wall_s": round(wall, 3),
        "commits_per_s": round(n / wall, 2),
        "lat_p50_ms": round(pct(lat, 50) * 1e3, 3),
        "lat_p99_ms": round(pct(lat, 99) * 1e3, 3),
        "lat_max_ms": round(max(lat) * 1e3, 3),
        "write_bytes": io1["write_bytes"] - io0["write_bytes"],
        "wchar": io1["wchar"] - io0["wchar"],
        "payload_bytes": n * size,
        "disk": tb,
        "disk_total_bytes": sum(v["bytes"] for v in tb.values()),
        "metrics": {k: v for k, v in metrics.items() if k.startswith(("nmm_store_", "nmm_merge", "nmm_gc_", "nmm_maintenance", "nmm_checkpoints"))},
    }
    print(json.dumps(res))


if __name__ == "__main__":
    main()
