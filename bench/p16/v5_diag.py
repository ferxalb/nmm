#!/usr/bin/env python3
"""Phase 1.6 V5 diagnostics (Workstream A.3). Load phase copied verbatim from bench/p15/v5_concurrent.py.

After quiescence, every query of the V5 query set is answered by the live server and by a server on a
copy whose index was rebuilt from scratch (twice, to separate rebuild-vs-rebuild from live-vs-rebuild),
with k = 20 and debug statistics. Complete responses are saved; every differing hit list is classified.

Original description:

1. A fresh store gets two pinned corpora (`source`, `trajs`) with `nmm put` + `nmm index`.
2. `nmm serve` runs with aggressive maintenance (every second, merge after 8 commits, 6 s GC
   grace, 4 kept manifests, checkpoint every 20 commits) and a partition cache of 2
   (`NMM_INDEX_CACHE_NS=2`), so partitions are evicted and reopened constantly.
3. For DURATION seconds, WRITERS threads PUT documents with a unique token into 6 namespaces
   and SEARCHERS threads search random namespaces (the 6 new ones plus the 2 corpora), mixing
   fetching searches and refs-only searches. Every response status is counted. Any status other
   than 200 or 503 is an error, and so is a fetched hit whose text is not in its document.
4. After the load stops and the index has caught up, a fixed query set (every namespace, corpus
   queries and written tokens) is answered by the server (refs-only, k = 20) and recorded.
5. The store is copied, its index is deleted and rebuilt with `nmm index`, and a server on the
   copy answers the same query set. Hit lists must be identical (key, version, ref, offset,
   len, score).

Usage: v5_concurrent.py BIN WORKDIR [DURATION] [WRITERS] [SEARCHERS]
Prints one JSON object; "pass" is the verdict.
"""
import http.client, json, os, random, shutil, signal, socket, subprocess, sys, threading, time, urllib.parse

NS_NEW = [f"v5n{i}" for i in range(6)]
NS_CORP = ["source", "trajs"]
WORDS = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa".split()


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def start(binp, store, extra, env):
    port = free_port()
    log = open(store + ".serve.log", "a")
    p = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--threads", "8", *extra],
                         stdout=log, stderr=log, env=env)
    t0 = time.time()
    while True:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/healthz")
            if c.getresponse().status == 200:
                return p, port
        except OSError:
            pass
        if time.time() - t0 > 120:
            raise SystemExit("server did not start")
        time.sleep(0.1)


def req(conn, method, path, body=None):
    conn.request(method, path, body=body)
    r = conn.getresponse()
    return r.status, r.read()


def metric(port, name):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    _, b = req(c, "GET", "/metrics")
    for line in b.decode().splitlines():
        k, _, v = line.partition(" ")
        if k == name:
            return float(v)
    return None


def search(conn, ns, q, k=20, refs_only=True):
    qs = {"ns": ns, "q": q, "k": k, "debug": "1"}
    if refs_only:
        qs["refs_only"] = "1"
    return req(conn, "GET", "/v1/search?" + urllib.parse.urlencode(qs))


def hit_list_v15(body):
    d = json.loads(body)
    return [(h.get("ns"), h["key"], h["version"], h["ref"], h["offset"], h["len"], round(h["score"], 4)) for h in d["hits"]]


def main():
    binp, w = sys.argv[1], sys.argv[2]
    dur = float(sys.argv[3]) if len(sys.argv) > 3 else 120
    nw = int(sys.argv[4]) if len(sys.argv) > 4 else 4
    nsr = int(sys.argv[5]) if len(sys.argv) > 5 else 4
    os.makedirs(w, exist_ok=True)
    st = os.path.join(w, "store")
    shutil.rmtree(st, ignore_errors=True)
    run = lambda *a: subprocess.run([binp, *a], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    run("init", "--store", st)
    run("put", "--store", st, "--no-index", "source", "bench-data/source/")
    run("put", "--store", st, "--no-index", "trajs", "bench-data/trajectories/")
    run("index", "--store", st)
    env = dict(os.environ, NMM_INDEX_CACHE_NS="2")
    maint = ["--maintenance-secs", "1", "--merge-every-commits", "8", "--gc-grace-secs", "6", "--keep-manifests", "4", "--checkpoint-every", "20"]
    p, port = start(binp, st, maint, env)

    stop = threading.Event()
    lock = threading.Lock()
    counts = {"put": {}, "search": {}, "bad_text": 0, "citations_checked": 0, "exceptions": 0}
    tokens = []

    def bump(kind, status):
        with lock:
            counts[kind][str(status)] = counts[kind].get(str(status), 0) + 1

    def writer(wi):
        r = random.Random(wi)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        i = 0
        while not stop.is_set():
            ns = NS_NEW[r.randrange(len(NS_NEW))]
            tok = f"tok{wi}x{i}q"
            body = (" ".join(r.choice(WORDS) for _ in range(40)) + f" {tok}\n").encode() * 3
            try:
                s, _ = req(conn, "PUT", f"/v1/objects/{ns}/w{wi}-d{i}", body)
            except OSError:
                with lock:
                    counts["exceptions"] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
                continue
            bump("put", s)
            if s == 200:
                with lock:
                    tokens.append((ns, tok, f"w{wi}-d{i}"))
            i += 1

    def searcher(si):
        r = random.Random(1000 + si)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        while not stop.is_set():
            ns = r.choice(NS_NEW + NS_CORP)
            q = " ".join(r.choice(WORDS) for _ in range(2))
            fetch = r.random() < 0.3
            try:
                s, b = search(conn, ns, q, k=10, refs_only=not fetch)
            except OSError:
                with lock:
                    counts["exceptions"] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
                continue
            bump("search", s)
            if s == 200 and fetch:
                # Byte-exact citations: the delivered text equals the cited byte range of the
                # cited object version, read back through the object API.
                for h in json.loads(b)["hits"][:3]:
                    t = h.get("text")
                    if t is None:
                        continue
                    key = urllib.parse.quote(h["key"], safe="")
                    conn.request("GET", f"/v1/objects/{ns}/{key}?version={h['version']}",
                                 headers={"Range": f"bytes={h['offset']}-{h['offset'] + h['len'] - 1}"})
                    rr = conn.getresponse()
                    got = rr.read()
                    with lock:
                        counts["citations_checked"] += 1
                        if rr.status != 206 or got != t.encode() or len(got) != h["len"]:
                            counts["bad_text"] += 1

    ths = [threading.Thread(target=writer, args=(i,), daemon=True) for i in range(nw)]
    ths += [threading.Thread(target=searcher, args=(i,), daemon=True) for i in range(nsr)]
    t0 = time.time()
    for t in ths:
        t.start()
    time.sleep(dur)
    stop.set()
    for t in ths:
        t.join(timeout=60)
    load_s = time.time() - t0
    # Quiescence: the index catches up with the store.
    t1 = time.time()
    while metric(port, "nmm_index_seq") < metric(port, "nmm_store_seq"):
        if time.time() - t1 > 300:
            break
        time.sleep(0.5)
    caught_up = metric(port, "nmm_index_seq") >= metric(port, "nmm_store_seq")
    m_after = {k: metric(port, k) for k in ("nmm_merge_total", "nmm_maintenance_runs_total", "nmm_maintenance_errors_total",
                                             "nmm_gc_manifests_deleted_total", "nmm_gc_segments_deleted_total",
                                             "nmm_index_cache_evictions_total", "nmm_index_partition_opens_total", "nmm_store_seq")}
    r = random.Random(7)
    qset = [(ns, " ".join(r.choice(WORDS) for _ in range(2))) for ns in NS_NEW + NS_CORP for _ in range(10)]
    sample = r.sample(tokens, min(200, len(tokens)))
    qset += [(ns, tok) for ns, tok, _ in sample]
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    live = []
    token_missing = 0
    for ns, q in qset:
        s, b = search(conn, ns, q)
        live.append(json.loads(b) if s == 200 else {"status": s})
    for (ns, tok, key), res in zip(sample, live[len(qset) - len(sample):]):
        if not ("hits" in res and any(h["key"] == key for h in res["hits"])):
            token_missing += 1
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=120)
    vr = subprocess.run([binp, "verify", "--store", st], capture_output=True, text=True)


    out_dir = os.path.join(w, "diag")
    os.makedirs(out_dir, exist_ok=True)
    rebuilt = []
    for r_i in range(2):
        cp = os.path.join(w, f"rebuilt{r_i}")
        shutil.rmtree(cp, ignore_errors=True)
        shutil.copytree(st, cp, symlinks=True)
        shutil.rmtree(os.path.join(cp, "index"))
        run("index", "--store", cp)
        p2, port2 = start(binp, cp, ["--maintenance-secs", "0"], env)
        conn = http.client.HTTPConnection("127.0.0.1", port2, timeout=120)
        fresh = []
        for ns, q in qset:
            s, b = search(conn, ns, q)
            fresh.append(json.loads(b) if s == 200 else {"status": s})
        p2.send_signal(signal.SIGTERM)
        p2.wait(timeout=120)
        rebuilt.append(fresh)
    json.dump({"qset": qset, "live": live, "rebuilt": rebuilt}, open(os.path.join(out_dir, "responses.json"), "w"))
    def ident(h):
        return (h["key"], h["version"], h["ref"], h["offset"], h["len"])
    def v15(r):  # the Phase 1.5 comparison tuple
        return [(h.get("ns"), h["key"], h["version"], h["ref"], h["offset"], h["len"], round(h["score"], 4)) for h in r.get("hits", [])]
    def classify(a, b):
        if v15(a) == v15(b):
            return "SAME"
        if a.get("debug") != b.get("debug"):
            return "POPULATION"
        ha, hb = a["hits"], b["hits"]
        fa = {h["fragment"]: h["score"] for h in ha}
        fb = {h["fragment"]: h["score"] for h in hb}
        if any(fa[f] != fb[f] for f in fa.keys() & fb.keys()):
            return "SCORE"
        by_frag_a = {h["fragment"]: ident(h) for h in ha}
        by_frag_b = {h["fragment"]: ident(h) for h in hb}
        if any(by_frag_a[f] != by_frag_b[f] for f in by_frag_a.keys() & by_frag_b.keys()):
            return "VISIBILITY"
        sa, sb = [h["score"] for h in ha], [h["score"] for h in hb]
        if sa == sb:
            return "TIE"  # same score sequence: only the identity among equal scores differs
        if len(ha) != len(hb):
            return "TRUNCATION"
        return "OTHER"
    rows = []
    for i, (ns, q) in enumerate(qset):
        c_lr = classify(live[i], rebuilt[0][i])
        c_rr = classify(rebuilt[0][i], rebuilt[1][i])
        if c_lr != "SAME" or c_rr != "SAME":
            a, b = live[i].get("hits", []), rebuilt[0][i].get("hits", [])
            first = next((j for j in range(min(len(a), len(b))) if ident(a[j]) != ident(b[j])), min(len(a), len(b)))
            rows.append({"i": i, "ns": ns, "q": q, "live_vs_rebuild": c_lr, "rebuild_vs_rebuild": c_rr, "first_diff_pos": first,
                         "score_at_first_diff": [a[first]["score"] if first < len(a) else None, b[first]["score"] if first < len(b) else None],
                         "tied_at_first_diff": first < len(a) and first < len(b) and a[first]["score"] == b[first]["score"]})
    counts = {}
    for r_ in rows:
        for k in ("live_vs_rebuild", "rebuild_vs_rebuild"):
            counts.setdefault(k, {}).setdefault(r_[k], 0)
            counts[k][r_[k]] += 1
    res = {"bin": binp, "queries": len(qset), "load_s": round(load_s, 1), "tokens_acked": len(tokens), "index_caught_up": caught_up,
           "token_missing": token_missing, "verify_rc": vr.returncode, "counts": counts, "diff_rows": rows,
           "v15_hit_list_diffs": sum(1 for i in range(len(qset)) if v15(live[i]) != v15(rebuilt[0][i])),
           "rebuild_vs_rebuild_diffs": sum(1 for i in range(len(qset)) if v15(rebuilt[0][i]) != v15(rebuilt[1][i]))}
    print(json.dumps(res))


if __name__ == "__main__":
    main()
