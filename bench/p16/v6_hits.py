#!/usr/bin/env python3
"""Phase 1.6 V6 / V6' hit-list capture on the pinned B2 workload.

Serves BIN on STORE (read-only use; give it a copy) and runs the B2 churn queries
(bench/p14/churn.py: 8 namespaces x 150 queries, gen_queries seeds 3000+j, k=10, refs_only)
in round-robin order with one client. Writes every hit list with unrounded scores and fragment
hashes, and `hits_sha256` computed exactly as churn.py does (key, version, offset, score
rounded to 4 places), so it is comparable with the B2 runs.
Usage: v6_hits.py --bin BIN --store STORE --out OUT.json [--collector reference] [--port P]
"""
import argparse, hashlib, http.client, json, os, subprocess, sys, time, urllib.parse
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
sys.path.insert(0, os.path.join(ROOT, "bench", "p12"))
from http_search import gen_queries  # noqa: E402

CORP = [("source", "bench-data/source"), ("trajs", "bench-data/trajectories"), ("swesmith", "bench-data/swesmith_trajs"),
        ("trajs_extra", "bench-data/trajs_extra"), ("nebius5_11", "bench-data/scale/nebius5_11"),
        ("swesmith1_7", "bench-data/scale/swesmith1_7"), ("swezero", "bench-data/scale/swezero"),
        ("swezero4_9", "bench-data/scale/swezero4_9")]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--store", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--collector", default=""); ap.add_argument("--port", type=int, default=7797)
    a = ap.parse_args()
    sets = [[(ns, x["q"]) for x in gen_queries(os.path.join(ROOT, d), 150, 3000 + j)] for j, (ns, d) in enumerate(CORP)]
    # churn.py's "roundrobin" order (query i of every namespace, in namespace order); churn.py
    # runs main() at import, so the order is reproduced here.
    qs = [sets[j][i] for i in range(max(len(x) for x in sets)) for j in range(len(sets)) if i < len(sets[j])]
    env = dict(os.environ, NMM_INDEX_CACHE_NS="64")
    import socket
    sk = socket.socket(); sk.bind(("127.0.0.1", 0)); a.port = sk.getsockname()[1]; sk.close()
    args = [a.bin, "serve", "--store", a.store, "--listen", f"127.0.0.1:{a.port}", "--threads", "4"]
    # Maintenance off where the binary has the flag (Phase 1.5+); the Phase 1.4 baseline has none.
    if "--maintenance-secs" in subprocess.run([a.bin, "serve", "--help"], capture_output=True, text=True).stdout:
        args += ["--maintenance-secs", "0"]
    srv = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
    try:
        for _ in range(600):
            try:
                c = http.client.HTTPConnection("127.0.0.1", a.port, timeout=5); c.request("GET", "/healthz")
                if c.getresponse().status == 200:
                    break
            except OSError:
                if srv.poll() is not None:
                    raise SystemExit(f"server exited with {srv.returncode}")
                time.sleep(0.2)
        conn = http.client.HTTPConnection("127.0.0.1", a.port, timeout=120)
        hits = []
        for ns, q in qs:
            p = {"ns": ns, "q": q, "k": 10, "refs_only": "1"}
            if a.collector:
                p["collector"] = a.collector
            conn.request("GET", "/v1/search?" + urllib.parse.urlencode(p))
            r = conn.getresponse(); body = r.read()
            if r.status != 200:
                raise SystemExit(f"status {r.status}: {body[:200]}")
            hits.append([[h["key"], h["version"], h["offset"], h["score"], h.get("fragment")] for h in json.loads(body)["hits"]])
    finally:
        srv.terminate(); srv.wait()
    hl = [[[k, v, o, round(s, 4)] for k, v, o, s, _ in x] for x in hits]
    out = {"bin": a.bin, "bin_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "store": a.store,
           "collector": a.collector or "default", "queries": len(qs), "hits_sha256": hashlib.sha256(json.dumps(hl).encode()).hexdigest(),
           "qs": qs, "hits": hits}
    json.dump(out, open(a.out, "w"))
    print(json.dumps({k: out[k] for k in ("bin_sha256", "store", "collector", "queries", "hits_sha256")}))


main()
