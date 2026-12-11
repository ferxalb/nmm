#!/usr/bin/env python3
"""Bounded partition cache under churn: `nmm serve` with NMM_INDEX_CACHE_NS=N, queries cycle
round-robin over all namespaces (every query a likely cache miss when N < #ns). Records latency,
server RSS after every 100 queries, and compares each hit list with a run using the default cache
(64 partitions, no evictions): eviction must never change results.
Usage: cache_churn.py --bin NMM --store DIR --cache N --corpus ns=DIR ... --out OUT.json"""
import argparse, http.client, json, os, signal, subprocess, sys, time, urllib.parse
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from http_search import gen_queries, summ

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
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
        lat, rss, hits = [], [], []
        for i, (ns, q) in enumerate(qs):
            t = time.perf_counter()
            conn.request("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10, "refs_only": "1"}))
            r = conn.getresponse(); body = r.read(); lat.append((time.perf_counter() - t) * 1e3)
            assert r.status == 200, body[:200]
            hits.append([[h["key"], h["version"], h["offset"], round(h["score"], 4)] for h in json.loads(body)["hits"]])
            if i % 100 == 99:
                rss.append(int([l for l in open(f"/proc/{srv.pid}/status") if l.startswith("VmRSS")][0].split()[1]))
        return {"latency": summ(lat), "rss_kib_every_100": rss, "hits": hits}
    finally:
        srv.send_signal(signal.SIGTERM); srv.wait(timeout=60)

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--store", required=True); ap.add_argument("--cache", type=int, default=2)
ap.add_argument("--corpus", action="append", required=True); ap.add_argument("--per-ns", type=int, default=150); ap.add_argument("--out", required=True)
a = ap.parse_args()
corp = [c.split("=", 1) for c in a.corpus]
sets = [[(ns, x["q"]) for x in gen_queries(d, a.per_ns, 3000 + j)] for j, (ns, d) in enumerate(corp)]
qs = [s[i] for i in range(a.per_ns) for s in sets]  # round-robin over namespaces
churn = run(a.bin, a.store, a.cache, qs, 7793)
ref = run(a.bin, a.store, 64, qs, 7794)
diff = sum(1 for x, y in zip(churn["hits"], ref["hits"]) if x != y)
out = {"bin": a.bin, "cache_ns": a.cache, "namespaces": len(corp), "queries": len(qs), "churn": {k: v for k, v in churn.items() if k != "hits"},
       "reference_cache64": {k: v for k, v in ref.items() if k != "hits"}, "differing_hit_lists": diff}
json.dump(out, open(a.out, "w"), indent=1)
print(json.dumps({k: out[k] for k in ("cache_ns", "queries", "differing_hit_lists")}), "churn p95", round(churn["latency"]["p95_ms"], 2), "ref p95", round(ref["latency"]["p95_ms"], 2),
      "rss churn max MiB", max(churn["rss_kib_every_100"]) // 1024, "ref max MiB", max(ref["rss_kib_every_100"]) // 1024)
