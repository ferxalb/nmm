#!/usr/bin/env python3
"""Phase 1.3 Workstream B: partition cache under working sets larger than the cache.

`nmm serve` with NMM_INDEX_CACHE_NS=C; queries (held-out generator, seed 4000+j per namespace)
are issued over one keep-alive connection in a namespace order drawn from a distribution:
  uniform     each query picks a namespace uniformly at random (seeded)
  zipf        namespace rank r chosen with p ~ 1/r^1.1 (rank order = sorted namespace names, seeded shuffle)
  sequential  round-robin over namespaces (the Phase 1.2 churn order: every query a miss when C < #ns)
  bursty      runs of 1..32 consecutive queries on one namespace, namespaces chosen uniformly
Closed loop, one client (latency per request; no coordinated-omission correction is needed because
nothing is paced). Every hit list is compared with a reference run of the same binary with a cache
that holds every namespace (no evictions): eviction must never change results.
Reports p50/p95/p99/p99.9/max, server RSS samples and the server's /v1/stats cache counters.
Usage: p13_cache_dist.py --bin NMM --store DIR --cache C --dist D --corpus ns=DIR ... --out OUT.json"""
import argparse, http.client, json, os, random, signal, subprocess, sys, time, urllib.parse
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "p12"))
from http_search import gen_queries


def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, max(0, int(round(p / 100 * (len(v) - 1)))))]


def summ(v):
    return {"n": len(v), "mean_ms": sum(v) / len(v), "p50_ms": pct(v, 50), "p95_ms": pct(v, 95), "p99_ms": pct(v, 99), "p999_ms": pct(v, 99.9), "max_ms": max(v)}


def order(dist, names, n, seed):
    r = random.Random(seed)
    if dist == "uniform":
        return [r.randrange(len(names)) for _ in range(n)]
    if dist == "sequential":
        return [i % len(names) for i in range(n)]
    if dist == "zipf":
        ranks = list(range(len(names)))
        r.shuffle(ranks)
        w = [1 / (i + 1) ** 1.1 for i in range(len(names))]
        return [ranks[r.choices(range(len(names)), weights=w)[0]] for _ in range(n)]
    if dist == "bursty":
        out = []
        while len(out) < n:
            out += [r.randrange(len(names))] * r.randint(1, 32)
        return out[:n]
    raise SystemExit(dist)


def run(binp, store, cache, qs, port):
    env = dict(os.environ, NMM_INDEX_CACHE_NS=str(cache))
    srv = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
    try:
        t0 = time.time()
        while True:
            try:
                c = http.client.HTTPConnection("127.0.0.1", port, timeout=5); c.request("GET", "/healthz")
                if c.getresponse().read() == b"ok": break
            except OSError: pass
            if time.time() - t0 > 60: raise SystemExit("no server")
            time.sleep(0.05)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        lat, rss, hits = [], [], []
        for i, (ns, q) in enumerate(qs):
            t = time.perf_counter()
            conn.request("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10, "refs_only": "1"}))
            r = conn.getresponse(); body = r.read(); lat.append((time.perf_counter() - t) * 1e3)
            assert r.status == 200, body[:200]
            hits.append([[h["key"], h["version"], h["offset"], round(h["score"], 4)] for h in json.loads(body)["hits"]])
            if i % 100 == 99:
                rss.append(int([l for l in open(f"/proc/{srv.pid}/status") if l.startswith("VmRSS")][0].split()[1]))
        conn.request("GET", "/v1/stats"); st = conn.getresponse().read()
        try:
            stats = json.loads(st)
        except ValueError:
            stats = None
        return {"latency": summ(lat), "rss_kib_every_100": rss, "server_stats": stats, "hits": hits}
    finally:
        srv.send_signal(signal.SIGTERM); srv.wait(timeout=60)


ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--store", required=True); ap.add_argument("--cache", type=int, default=2)
ap.add_argument("--dist", required=True); ap.add_argument("--corpus", action="append", required=True)
ap.add_argument("--queries", type=int, default=1200); ap.add_argument("--seed", type=int, default=13); ap.add_argument("--out", required=True)
ap.add_argument("--no-ref", action="store_true")
a = ap.parse_args()
corp = [c.split("=", 1) for c in a.corpus]
names = [ns for ns, _ in corp]
pools = [[x["q"] for x in gen_queries(d, a.queries, 4000 + j)] for j, (ns, d) in enumerate(corp)]
seq = order(a.dist, names, a.queries, a.seed)
used = [0] * len(names)
qs = []
for i in seq:
    qs.append((names[i], pools[i][used[i] % len(pools[i])])); used[i] += 1
res = run(a.bin, a.store, a.cache, qs, 7795)
out = {"bin": a.bin, "cache_ns": a.cache, "dist": a.dist, "seed": a.seed, "namespaces": len(names), "queries": len(qs),
       "per_ns_queries": dict(zip(names, used)), "run": {k: v for k, v in res.items() if k != "hits"}}
if not a.no_ref:
    ref = run(a.bin, a.store, max(64, len(names)), qs, 7796)
    out["reference"] = {k: v for k, v in ref.items() if k != "hits"}
    out["differing_hit_lists"] = sum(1 for x, y in zip(res["hits"], ref["hits"]) if x != y)
json.dump(out, open(a.out, "w"), indent=1)
L = res["latency"]
print(a.dist, "cache", a.cache, "p50 %.2f p95 %.2f p99 %.2f max %.1f" % (L["p50_ms"], L["p95_ms"], L["p99_ms"], L["max_ms"]), "diff", out.get("differing_hit_lists"))
