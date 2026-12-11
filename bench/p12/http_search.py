#!/usr/bin/env python3
"""Phase 1.2 retrieval harness over HTTP (`nmm serve`), usable with any NMM binary.

1. Query sets are generated from the *raw corpus files* (independent of NMM internals):
   seeded file choice, random offset, 600-byte window, 2-3 alphabetic words (>=4 chars) — the
   same query shape as Phase 1.1's `bench search`. `--seed` selects the set: by convention seed 1 =
   tuning set, seed 2 = held-out evaluation set (never used for tuning decisions).
2. For each binary: start `nmm serve`, warm up one full pass, then run the measured passes
   sequentially over one keep-alive connection: refs-only and with-text (budget 8192). Records
   client-side HTTP end-to-end latency and the engine's own `timings.total_us`.
3. Writes every query's hit list (key, version, offset, len, score, sha256(text)) so two binaries
   can be compared hit-for-hit (ranking/text equivalence).
Usage: http_search.py --bin NMM --store DIR --corpus ns=DIR [--corpus ...] --seed 2 --queries 500 --out OUT.json
"""
import argparse, hashlib, http.client, json, os, random, re, signal, statistics, subprocess, sys, time, urllib.parse

WORD = re.compile(r"[^\W\d_]{4,}")


def words_of(t):
    # Mirrors bench.rs words_of: split on non-alphanumeric, keep all-alphabetic tokens of len >= 4.
    return [w for w in re.split(r"[^0-9A-Za-zÀ-￿]", t) if len(w) >= 4 and w.isalpha()]


def gen_queries(corpus_dir, n, seed):
    files = []
    for d, _, fs in os.walk(corpus_dir):
        for f in fs:
            files.append(os.path.join(d, f))
    files.sort()
    r = random.Random(seed)
    out, tries = [], 0
    while len(out) < n and tries < n * 50:
        tries += 1
        p = files[r.randrange(len(files))]
        sz = os.path.getsize(p)
        if sz <= 64:
            continue
        off = r.randrange(max(sz - 1, 1))
        with open(p, "rb") as fh:
            fh.seek(off)
            b = fh.read(600)
        ws = words_of(b.decode("utf-8", "replace"))
        if len(ws) < 6:
            continue
        i = r.randrange(1, len(ws) - 3)
        k = r.randint(2, 3)
        out.append({"q": " ".join(ws[i:i + k]), "key": os.path.relpath(p, corpus_dir)})
    return out


def pct(v, p):
    v = sorted(v)
    if not v:
        return None
    i = min(len(v) - 1, max(0, int(round(p / 100 * (len(v) - 1)))))
    return v[i]


def summ(v):
    return {"n": len(v), "mean_ms": statistics.mean(v), "p50_ms": pct(v, 50), "p95_ms": pct(v, 95), "p99_ms": pct(v, 99), "max_ms": max(v)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--store", required=True)
    ap.add_argument("--corpus", action="append", required=True, help="ns=DIR")
    ap.add_argument("--seed", type=int, default=2)
    ap.add_argument("--queries", type=int, default=500)
    ap.add_argument("--k", type=int, default=10)
    ap.add_argument("--budget", type=int, default=8192)
    ap.add_argument("--port", type=int, default=7791)
    ap.add_argument("--threads", type=int, default=8)
    ap.add_argument("--out", required=True)
    ap.add_argument("--union", action="store_true", help="instead of per-namespace runs, search ns=<all corpora joined by ','> "
                    "(cross-namespace global BM25) with the union of the per-corpus query sets; candidate binaries only")
    a = ap.parse_args()
    corp = [c.split("=", 1) for c in a.corpus]
    qsets = {ns: gen_queries(d, a.queries, a.seed * 1000 + j) for j, (ns, d) in enumerate(corp)}
    if a.union:
        joined = ",".join(ns for ns, _ in corp)
        qsets = {joined: [dict(q, ns=ns) for ns, _ in corp for q in qsets[ns]]}
        corp = [(joined, None)]
    env = dict(os.environ)
    srv = subprocess.Popen([a.bin, "serve", "--store", a.store, "--listen", f"127.0.0.1:{a.port}", "--threads", str(a.threads)],
                           stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
    try:
        t0 = time.time()
        while True:
            try:
                c = http.client.HTTPConnection("127.0.0.1", a.port, timeout=5)
                c.request("GET", "/healthz")
                if c.getresponse().read() == b"ok":
                    break
            except OSError:
                pass
            if time.time() - t0 > 120 or srv.poll() is not None:
                raise SystemExit("server did not start: " + (srv.stderr.read().decode() if srv.poll() is not None else "timeout"))
            time.sleep(0.05)
        conn = http.client.HTTPConnection("127.0.0.1", a.port, timeout=60)

        def ask(ns, q, refs_only):
            params = {"ns": ns, "q": q, "k": a.k}
            if refs_only:
                params["refs_only"] = "1"
            else:
                params["budget_bytes"] = a.budget
            t = time.perf_counter()
            conn.request("GET", "/v1/search?" + urllib.parse.urlencode(params))
            resp = conn.getresponse()
            body = resp.read()
            dt = (time.perf_counter() - t) * 1e3
            if resp.status != 200:
                raise SystemExit(f"search failed {resp.status}: {body[:300]!r}")
            return dt, json.loads(body)

        result = {"bin": a.bin, "bin_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "store": a.store, "seed": a.seed,
                  "queries_per_ns": a.queries, "k": a.k, "budget": a.budget, "ns": {}}
        for ns, _ in corp:
            qs = qsets[ns]
            for item in qs:  # warm-up pass (page cache, lazy partition open)
                ask(ns, item["q"], False)
            res = {}
            for mode in ("refs_only", "text"):
                lat, eng, hits, succ = [], [], [], 0
                for item in qs:
                    dt, r = ask(ns, item["q"], mode == "refs_only")
                    lat.append(dt)
                    eng.append(r["timings"]["total_us"] / 1e3)
                    hl = [[h["key"], h["version"], h["offset"], h["len"], round(h["score"], 4),
                           hashlib.sha256(h["text"].encode()).hexdigest()[:16] if h.get("text") is not None else None, h["also_in"], h["ref"]] for h in r["hits"]]
                    hits.append(hl)
                    succ += any(h["key"] == item["key"] and h.get("ns", item.get("ns")) == item.get("ns", h.get("ns")) for h in r["hits"])
                    if a.union:
                        for h, row in zip(r["hits"], hl):
                            row.append(h.get("ns"))
                res[mode] = {"http_latency": summ(lat), "engine_latency": summ(eng), "known_item_success_at_k": succ / len(qs), "hits": hits}
            res["queries"] = [x["q"] for x in qs]
            result["ns"][ns] = res
            print(ns, "text p95 http %.3f engine %.3f | refs p95 engine %.3f" % (res["text"]["http_latency"]["p95_ms"], res["text"]["engine_latency"]["p95_ms"],
                                                                                  res["refs_only"]["engine_latency"]["p95_ms"]), file=sys.stderr)
        json.dump(result, open(a.out, "w"))
    finally:
        srv.send_signal(signal.SIGTERM)
        srv.wait(timeout=60)


if __name__ == "__main__":
    main()
