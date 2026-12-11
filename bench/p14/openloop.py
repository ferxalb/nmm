#!/usr/bin/env python3
"""Open-loop HTTP load generator for `nmm serve` (Phase 1.4, P1-C).

Requests are scheduled on a fixed timeline (request i is due at t0 + i/rate), as in wrk2. A
request's latency runs from its *scheduled* time, not from when a worker got to it. Queueing
inside the generator therefore counts, and coordinated omission is avoided (RESEARCH.md
R14-12). Up to `--concurrency` requests are in flight at once. If every connection is busy, the
due requests wait, and their latency includes the wait.

Modes:
  capacity   closed loop at the given concurrency for --duration seconds. Prints the
             sustained successful request rate (the "capacity" that rates are relative to).
  open       open loop at --rate requests/second for --duration seconds.

Mix: searches drawn from --queries (one query per line), plus a --put-frac fraction of PUTs
of small documents into namespace `ol`.

Output (JSON): scheduled, sent, status counts, latency percentiles (ms) of 200s by kind, 503
count, the generator's lag (how late it sent the last scheduled requests), and errors.
"""
import argparse, http.client, json, random, threading, time, urllib.parse


def pct(xs, p):
    if not xs:
        return None
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100.0 * len(xs)))]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default="127.0.0.1"); ap.add_argument("--port", type=int, default=7700)
    ap.add_argument("--mode", choices=["capacity", "open"], default="open")
    ap.add_argument("--rate", type=float, default=100.0); ap.add_argument("--duration", type=float, default=30)
    ap.add_argument("--concurrency", type=int, default=32)
    ap.add_argument("--queries", required=True); ap.add_argument("--ns", default="")
    ap.add_argument("--k", type=int, default=10); ap.add_argument("--put-frac", type=float, default=0.0)
    ap.add_argument("--seed", type=int, default=14); ap.add_argument("--out", required=True)
    ap.add_argument("--slow-ms", type=float, default=1000.0, help="record requests slower than this (scheduled-to-done) with their timings")
    a = ap.parse_args()
    queries = [l.strip() for l in open(a.queries, encoding="utf-8") if l.strip()]
    rng = random.Random(a.seed)
    lock = threading.Lock()
    lat = {"search": [], "put": []}
    status = {}
    errors = [0]
    nxt = [0]
    lag = [0.0]
    slow = []
    t0 = time.perf_counter() + 0.2
    end = t0 + a.duration
    total = int(a.rate * a.duration) if a.mode == "open" else None

    def one(conn, i):
        r = random.Random(a.seed * 1_000_003 + i)
        if r.random() < a.put_frac:
            kind = "put"
            body = (" ".join(r.choice(queries).split()[:8]) + f" ol{i}\n").encode() * 8
            conn.request("PUT", f"/v1/objects/ol/k{i}", body=body)
        else:
            kind = "search"
            q = {"q": r.choice(queries), "k": a.k, "refs_only": "1"}
            if a.ns:
                q["ns"] = a.ns
            conn.request("GET", "/v1/search?" + urllib.parse.urlencode(q))
        resp = conn.getresponse(); resp.read()
        return kind, resp.status

    def worker():
        conn = http.client.HTTPConnection(a.host, a.port, timeout=60)
        while True:
            with lock:
                i = nxt[0]; nxt[0] += 1
            if a.mode == "open":
                if i >= total:
                    return
                due = t0 + i / a.rate
                now = time.perf_counter()
                if due > now:
                    time.sleep(due - now)
                else:
                    with lock:
                        lag[0] = max(lag[0], now - due)
            else:
                due = time.perf_counter()
                if due >= end:
                    return
            sent = time.perf_counter()
            try:
                kind, st = one(conn, i)
            except Exception:
                with lock:
                    errors[0] += 1
                conn.close(); conn = http.client.HTTPConnection(a.host, a.port, timeout=60)
                continue
            done = time.perf_counter()
            with lock:
                status[st] = status.get(st, 0) + 1
                if st == 200:
                    lat[kind].append((done - due) * 1000.0)
                if (done - due) * 1000.0 > a.slow_ms and len(slow) < 200:
                    slow.append({"i": i, "kind": kind, "status": st, "due_s": round(due - t0, 3),
                                 "queued_client_ms": round(max(0.0, sent - due) * 1000, 2), "service_ms": round((done - sent) * 1000, 2)})

    ths = [threading.Thread(target=worker, daemon=True) for _ in range(a.concurrency)]
    for t in ths:
        t.start()
    for t in ths:
        t.join()
    wall = time.perf_counter() - t0
    ok = sum(len(v) for v in lat.values())
    out = {"mode": a.mode, "rate": a.rate if a.mode == "open" else None, "duration_s": a.duration,
           "concurrency": a.concurrency, "put_frac": a.put_frac, "scheduled": total if total is not None else nxt[0],
           "wall_s": round(wall, 3), "ok": ok, "ok_per_s": round(ok / wall, 2), "status": {str(k): v for k, v in status.items()},
           "rejected_503": status.get(503, 0), "errors": errors[0], "max_send_lag_ms": round(lag[0] * 1000, 2),
           "slow_requests": slow}
    for kind, xs in lat.items():
        if xs:
            out[kind] = {"n": len(xs), **{f"p{p}": round(pct(xs, p), 3) for p in (50, 90, 95, 99, 99.9)}, "max": round(max(xs), 3)}
    json.dump(out, open(a.out, "w"), indent=1)
    print(json.dumps(out))


main()
