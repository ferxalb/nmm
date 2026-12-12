#!/usr/bin/env python3
"""Phase 1 closure: concurrent group-commit throughput and latency of `nmm serve`.

C client threads, each with its own keep-alive connection, PUT `size` random bytes to unique
keys for `dur` seconds, so the writer forms multi-PUT group commits (the path D1 changed). The
run reports PUTs/s, PUT latency percentiles, the mean group size (from the responses) and the
server's write_bytes per PUT. All PUTs must succeed.

Usage: group_bench.py BIN STORE CLIENTS SIZE DUR LABEL
Prints one JSON object.
"""
import http.client, json, os, random, signal, socket, subprocess, sys, threading, time


def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p


def pct(v, q):
    v = sorted(v)
    return v[min(len(v) - 1, int(q * len(v)))]


def main():
    binp, store, clients, size, dur, label = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5]), sys.argv[6]
    subprocess.run([binp, "init", "--store", store], check=True, capture_output=True)
    port = free_port()
    srv = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--threads", str(clients + 4)],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    t0 = time.time()
    while True:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=2); c.request("GET", "/healthz"); c.getresponse().read(); break
        except OSError:
            if time.time() - t0 > 30:
                raise SystemExit("no server")
            time.sleep(0.05)
    io0 = open(f"/proc/{srv.pid}/io").read()
    lat, groups, errors = [], [], [0]
    lock = threading.Lock()
    start = time.time()

    def client(i):
        r = random.Random(1000 + i)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
        n = 0
        mine, gs = [], []
        while time.time() - start < dur:
            body = r.randbytes(size)
            t = time.perf_counter()
            conn.request("PUT", f"/v1/objects/g/c{i}-{n}", body)
            resp = conn.getresponse(); b = resp.read()
            dt = (time.perf_counter() - t) * 1e3
            if resp.status != 200:
                with lock:
                    errors[0] += 1
                continue
            mine.append(dt); gs.append(json.loads(b)["group_size"]); n += 1
        with lock:
            lat.extend(mine); groups.extend(gs)
    ths = [threading.Thread(target=client, args=(i,)) for i in range(clients)]
    for t in ths:
        t.start()
    for t in ths:
        t.join()
    wall = time.time() - start
    io1 = open(f"/proc/{srv.pid}/io").read()
    wb = lambda s: int([l for l in s.splitlines() if l.startswith("write_bytes")][0].split()[1])
    srv.send_signal(signal.SIGTERM); srv.wait(timeout=120)
    print(json.dumps({"label": label, "clients": clients, "size": size, "dur_s": dur, "puts": len(lat), "errors": errors[0],
                      "puts_per_s": len(lat) / wall, "lat_p50_ms": pct(lat, 0.50), "lat_p99_ms": pct(lat, 0.99),
                      "mean_group_size": sum(groups) / max(1, len(groups)), "write_bytes_per_put": (wb(io1) - wb(io0)) / max(1, len(lat))}))


main()
