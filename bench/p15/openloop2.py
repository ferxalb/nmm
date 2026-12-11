#!/usr/bin/env python3
"""Phase 1.5 R-11: open-loop HTTP load without a client-side queue.

The Phase 1.4 generator (bench/p14/openloop.py) keeps at most --concurrency requests in flight
and lets later requests wait inside the generator. Past saturation the excess offered load
therefore queues in the *client*, and the server's own bounds (connection cap, request queue,
deadline) are never reached. Here every request is sent at its scheduled time, on an idle
keep-alive connection if one exists and on a new connection otherwise, so the server sees the
full offered load. The only client limit is --max-open (descriptors); a request that would
exceed it is not hidden but counted as `client_capped`.

Every scheduled request ends in exactly one class:
  ok (2xx), rejected_503 (with or without Retry-After, counted separately), other_status,
  conn_error (refused/reset/closed before a response), timeout (no response within --timeout),
  client_capped.
`accounted == scheduled` is checked and reported. Latency runs from the scheduled time.

Usage: openloop2.py --port P --rate R --duration S --queries FILE --out OUT.json
       [--put-frac F] [--ns NS] [--k K] [--timeout S] [--max-open N] [--seed N]
"""
import argparse, asyncio, json, random, resource, time, urllib.parse


def pct(xs, p):
    if not xs:
        return None
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100.0 * len(xs)))]


async def read_response(reader):
    line = await reader.readline()
    if not line:
        raise ConnectionError("closed before status line")
    status = int(line.split()[1])
    headers = {}
    while True:
        h = await reader.readline()
        if not h:
            raise ConnectionError("closed in headers")
        if h in (b"\r\n", b"\n"):
            break
        k, _, v = h.decode("latin-1").partition(":")
        headers[k.strip().lower()] = v.strip()
    n = int(headers.get("content-length", "0"))
    if n:
        await reader.readexactly(n)
    return status, headers


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", default="127.0.0.1"); ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--rate", type=float, required=True); ap.add_argument("--duration", type=float, default=30)
    ap.add_argument("--queries", required=True); ap.add_argument("--ns", default="")
    ap.add_argument("--k", type=int, default=10); ap.add_argument("--put-frac", type=float, default=0.0)
    ap.add_argument("--timeout", type=float, default=30.0); ap.add_argument("--max-open", type=int, default=8000)
    ap.add_argument("--seed", type=int, default=15); ap.add_argument("--out", required=True)
    a = ap.parse_args()
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))
    a.max_open = min(a.max_open, hard - 64)
    queries = [l.strip() for l in open(a.queries, encoding="utf-8") if l.strip()]
    total = int(a.rate * a.duration)
    res = {"ok": 0, "rejected_503": 0, "rejected_503_no_retry_after": 0, "other_status": 0, "conn_error": 0, "timeout": 0, "client_capped": 0}
    status = {}
    lat = {"search": [], "put": []}
    lat_503 = []
    # Per-second timeline by scheduled time: [ok latencies (ms), 503 count, other outcomes].
    timeline = {}
    idle = []
    open_n = [0]
    peak_open = [0]
    lag = [0.0]
    loop = asyncio.get_running_loop()
    t0 = loop.time() + 0.3

    def build(i):
        r = random.Random(a.seed * 1_000_003 + i)
        if r.random() < a.put_frac:
            body = (" ".join(r.choice(queries).split()[:8]) + f" ol{i}\n").encode() * 8
            return "put", f"PUT /v1/objects/ol/k{i} HTTP/1.1\r\nHost: x\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body
        q = {"q": r.choice(queries), "k": a.k, "refs_only": "1"}
        if a.ns:
            q["ns"] = a.ns
        return "search", f"GET /v1/search?{urllib.parse.urlencode(q)} HTTP/1.1\r\nHost: x\r\n\r\n".encode()

    async def one(i):
        due = t0 + i / a.rate
        now = loop.time()
        if due > now:
            await asyncio.sleep(due - now)
        else:
            lag[0] = max(lag[0], now - due)
        kind, req = build(i)
        conn = idle.pop() if idle else None
        if conn is None:
            if open_n[0] >= a.max_open:
                res["client_capped"] += 1
                return
            open_n[0] += 1
            peak_open[0] = max(peak_open[0], open_n[0])
            try:
                conn = await asyncio.wait_for(asyncio.open_connection(a.host, a.port), a.timeout)
            except asyncio.TimeoutError:
                open_n[0] -= 1
                res["timeout"] += 1
                return
            except OSError:
                open_n[0] -= 1
                res["conn_error"] += 1
                return
        reader, writer = conn
        try:
            writer.write(req)
            st, hd = await asyncio.wait_for(read_response(reader), a.timeout - max(0.0, loop.time() - due))
        except asyncio.TimeoutError:
            res["timeout"] += 1
            writer.close(); open_n[0] -= 1
            return
        except (OSError, ConnectionError, asyncio.IncompleteReadError, ValueError, IndexError):
            res["conn_error"] += 1
            writer.close(); open_n[0] -= 1
            return
        ms = (loop.time() - due) * 1000.0
        status[st] = status.get(st, 0) + 1
        sec = timeline.setdefault(int(due - t0), [[], 0, 0])
        if 200 <= st < 300:
            res["ok"] += 1
            lat[kind].append(ms)
            sec[0].append(ms)
        elif st == 503:
            res["rejected_503"] += 1
            lat_503.append(ms)
            sec[1] += 1
            if hd.get("retry-after") is None:
                res["rejected_503_no_retry_after"] += 1
        else:
            res["other_status"] += 1
        if hd.get("connection", "").lower() == "close":
            writer.close(); open_n[0] -= 1
        else:
            idle.append(conn)

    tasks = [asyncio.create_task(one(i)) for i in range(total)]
    await asyncio.gather(*tasks)
    wall = loop.time() - t0
    for _, w in idle:
        w.close()
    accounted = sum(v for k, v in res.items() if k != "rejected_503_no_retry_after")
    out = {"rate": a.rate, "duration_s": a.duration, "put_frac": a.put_frac, "scheduled": total, "accounted": accounted,
           "all_accounted": accounted == total, **res, "status": {str(k): v for k, v in sorted(status.items())},
           "wall_s": round(wall, 3), "ok_per_s": round(res["ok"] / wall, 2), "peak_open_connections": peak_open[0],
           "max_send_lag_ms": round(lag[0] * 1000, 2)}
    for kind, xs in lat.items():
        if xs:
            out[kind] = {"n": len(xs), **{f"p{p}": round(pct(xs, p), 3) for p in (50, 90, 99, 99.9)}, "max": round(max(xs), 3)}
    if lat_503:
        out["rejected_503_ms"] = {f"p{p}": round(pct(lat_503, p), 3) for p in (50, 99)}
    out["timeline"] = [{"s": k, "ok": len(v[0]), "p50": round(pct(v[0], 50), 2) if v[0] else None,
                        "p99": round(pct(v[0], 99), 2) if v[0] else None, "n503": v[1]} for k, v in sorted(timeline.items())]
    json.dump(out, open(a.out, "w"), indent=1)
    print(json.dumps(out))


asyncio.run(main())
