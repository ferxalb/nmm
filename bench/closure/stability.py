#!/usr/bin/env python3
"""Phase 1 closure: bounded mixed-workload stability run on real data (diagnostic, not V1).

One `nmm serve` on a fresh store, for DUR seconds:
- 2 writers (25 operations/s each by default) PUT real documents: new keys (60 %), realistic edits of an existing key (a line
  replaced, inserted or appended; 25 %), a byte-identical copy under another key (5 %), an
  unchanged re-PUT (5 %) and deletes (5 %). Every acknowledged version is recorded (sha256).
- 2 readers GET random acknowledged versions (`?version=N`, full and with `Range`), checked
  byte-for-byte; historical versions are included.
- 2 searchers run token queries (single and cross-namespace); every returned citation is
  checked against a ranged GET of the cited version (byte-exact text).
- An overload burst at 50 % of the run: 128 extra search clients and 16 unthrottled writers
  for 30 s. 503 + Retry-After
  is the expected answer beyond capacity; every request is accounted.
- A sampler records every 5 s: RSS, open descriptors, CPU seconds, store bytes on disk,
  store/index seq, merge debt, GC deferred and obsolete bytes.
After the load: drain (index caught up, merge debt 0, GC deferred 0), check every acknowledged
version again, capture the hit lists of a fixed query set (default collector and
`collector=reference`), stop, run deep `nmm verify`, then rebuild the index independently from
the store's final manifest (a copy with the index removed, `nmm index`), capture the same
queries on the rebuilt index and compare **exactly** (scores as printed f32, fragment ids,
order). Finally cold (page cache dropped) and warm reopen timings.

Usage: stability.py --bin BIN --work DIR --out OUT.json [--dur 1200] [--seed 20261212]
       [--corpus ns=dir ...] [--docs-per-ns 4000]
"""
import argparse, hashlib, http.client, json, os, random, shutil, signal, socket, subprocess, sys, threading, time, urllib.parse


def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p


class Client:
    def __init__(self, port, timeout=60):
        self.port, self.timeout, self.c = port, timeout, None

    def req(self, method, path, body=None, headers=None):
        for attempt in range(2):
            try:
                if self.c is None:
                    self.c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=self.timeout)
                self.c.request(method, path, body=body, headers=headers or {})
                r = self.c.getresponse(); b = r.read()
                return r.status, dict(r.getheaders()), b
            except (OSError, http.client.HTTPException):
                self.c = None
                if attempt:
                    raise


def pct(v, q):
    if not v:
        return None
    v = sorted(v); return round(v[min(len(v) - 1, int(q * len(v)))], 3)


def proc_stat(pid):
    st = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    tck = os.sysconf("SC_CLK_TCK")
    rss = next(int(l.split()[1]) for l in open(f"/proc/{pid}/status") if l.startswith("VmRSS"))
    hwm = next(int(l.split()[1]) for l in open(f"/proc/{pid}/status") if l.startswith("VmHWM"))
    io = {l.split(":")[0]: int(l.split(":")[1]) for l in open(f"/proc/{pid}/io")}
    return {"cpu_s": (int(st[11]) + int(st[12])) / tck, "rss_kib": rss, "hwm_kib": hwm, "fds": len(os.listdir(f"/proc/{pid}/fd")),
            "write_bytes": io["write_bytes"], "read_bytes": io["read_bytes"]}


def du(p):
    t = 0
    for dp, _, fs in os.walk(p):
        for f in fs:
            try:
                t += os.lstat(os.path.join(dp, f)).st_blocks * 512
            except OSError:
                pass
    return t


def metrics(cl):
    st, _, b = cl.req("GET", "/metrics")
    out = {}
    for l in b.decode().splitlines():
        if l and not l.startswith("#") and "{" not in l:
            k, v = l.split(" ", 1)
            try:
                out[k] = float(v)
            except ValueError:
                pass
    return out


def load_corpus(spec, n, rng):
    ns, d = spec.split("=", 1)
    files = []
    for dp, _, fs in os.walk(d):
        for f in fs:
            p = os.path.join(dp, f)
            try:
                sz = os.path.getsize(p)
            except OSError:
                continue
            if 0 < sz <= (1 << 20):
                files.append(p)
    files.sort()
    pick = rng.sample(files, min(n, len(files)))
    docs = []
    for p in pick:
        b = open(p, "rb").read()
        docs.append((os.path.relpath(p, d).replace(os.sep, "/").replace(" ", "_")[:200], b))
    h = hashlib.sha256()
    for k, b in docs:
        h.update(k.encode()); h.update(hashlib.sha256(b).digest())
    return ns, docs, {"ns": ns, "dir": d, "files_available": len(files), "sampled": len(docs), "bytes": sum(len(b) for _, b in docs), "sample_sha256": h.hexdigest()}


def edit(rng, b):
    lines = b.split(b"\n")
    k = rng.randrange(3)
    i = rng.randrange(len(lines))
    tag = f"edit-{rng.getrandbits(48):012x}".encode()
    if k == 0:
        lines[i] = lines[i] + b" " + tag
    elif k == 1:
        lines.insert(i, b"inserted line " + tag)
    else:
        lines.append(b"appended " + tag)
    return b"\n".join(lines)


def words_of(b, rng, n):
    ws = [w for w in b.decode("utf-8", "replace").split() if w.isalnum() and 3 < len(w) < 20]
    return [rng.choice(ws) for _ in range(n)] if ws else []


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--work", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--dur", type=float, default=1200); ap.add_argument("--seed", type=int, default=20261212)
    ap.add_argument("--corpus", action="append", default=[]); ap.add_argument("--docs-per-ns", type=int, default=4000)
    ap.add_argument("--put-rate", type=float, default=25.0, help="steady-state PUT/DELETE per second per writer (0 = unthrottled)")
    ap.add_argument("--serve-args", default="--maintenance-secs 5 --gc-grace-secs 30 --keep-manifests 8")
    a = ap.parse_args()
    rng = random.Random(a.seed)
    corpora = [load_corpus(c, a.docs_per_ns, rng) for c in (a.corpus or ["src=bench-data/source", "traj=bench-data/trajectories"])]
    nss = [c[0] for c in corpora]
    pool = {c[0]: c[1] for c in corpora}
    shutil.rmtree(a.work, ignore_errors=True); os.makedirs(a.work)
    store = os.path.join(a.work, "store")
    subprocess.run([a.bin, "init", "--store", store], check=True, capture_output=True)
    port = free_port()
    log = open(os.path.join(a.work, "server.log"), "w")
    srv = subprocess.Popen([a.bin, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--threads", "16", *a.serve_args.split()],
                           stdout=subprocess.DEVNULL, stderr=log)
    cl0 = Client(port)
    t0 = time.time()
    while True:
        try:
            if cl0.req("GET", "/healthz")[0] == 200:
                break
        except Exception:
            time.sleep(0.05)
        if time.time() - t0 > 30:
            raise SystemExit("no server")
    lock = threading.Lock()
    acked = {}       # (ns, key) -> list of (version, sha256 or None for delete, bytes or None)
    latest = {}      # (ns, key) -> bytes of the latest live version
    counters = {k: 0 for k in ("put_ok", "put_unchanged", "delete_ok", "write_err", "write_503", "get_ok", "get_mismatch", "get_err",
                               "range_ok", "range_mismatch", "search_ok", "search_503", "search_err", "citations_ok", "citations_bad",
                               "burst_ok", "burst_503", "burst_other", "logical_bytes_put")}
    errors = []
    lat = {"put": [], "get": [], "search": []}
    stop = threading.Event()
    start = time.time()
    cursor = {ns: 0 for ns in nss}

    def bump(k, n=1):
        with lock:
            counters[k] += n

    def writer(i, rate=None, until=None):
        r = random.Random(a.seed * 10 + i); cl = Client(port)
        rate = a.put_rate if rate is None else rate
        nxt = time.time()
        while not stop.is_set() and (until is None or time.time() < until):
            if rate > 0:
                nxt += 1.0 / rate
                d = nxt - time.time()
                if d > 0:
                    stop.wait(d)
            ns = r.choice(nss); x = r.random()
            with lock:
                live = [k for k in latest if k[0] == ns]
            if x < 0.60 or not live:
                with lock:
                    j = cursor[ns]; cursor[ns] += 1
                if j >= len(pool[ns]):
                    j = r.randrange(len(pool[ns]))
                key = f"w{i}/{pool[ns][j][0]}"; body = pool[ns][j][1]
            elif x < 0.85:
                k = r.choice(live); key = k[1]
                with lock:
                    body = edit(r, latest[k])
            elif x < 0.90:
                k = r.choice(live)
                with lock:
                    body = latest[k]
                key = f"copy{i}/{r.getrandbits(40):010x}"
            elif x < 0.95:
                k = r.choice(live); key = k[1]
                with lock:
                    body = latest[k]
            else:
                k = r.choice(live); key = k[1]
                t = time.perf_counter()
                st, h, b = cl.req("DELETE", f"/v1/objects/{ns}/{urllib.parse.quote(key, safe='')}")
                if st == 200:
                    v = json.loads(b)["deleted_version"]
                    with lock:
                        acked.setdefault((ns, key), []).append((v, None, None)); latest.pop((ns, key), None); counters["delete_ok"] += 1
                elif st not in (404,):
                    bump("write_503" if st == 503 else "write_err")
                continue
            t = time.perf_counter()
            try:
                st, h, b = cl.req("PUT", f"/v1/objects/{ns}/{urllib.parse.quote(key, safe='')}", body=body)
            except Exception as e:
                bump("write_err"); errors.append(f"PUT {ns}/{key}: {e}"); continue
            dt = (time.perf_counter() - t) * 1e3
            if st == 200:
                p = json.loads(b)["put"]
                with lock:
                    lat["put"].append(dt)
                    counters["logical_bytes_put"] += len(body)
                    if p.get("unchanged"):
                        counters["put_unchanged"] += 1
                    else:
                        acked.setdefault((ns, key), []).append((p["version"], hashlib.sha256(body).hexdigest(), body))
                        counters["put_ok"] += 1
                    latest[(ns, key)] = body
            else:
                bump("write_503" if st == 503 else "write_err")
                if st != 503:
                    with lock:
                        errors.append(f"PUT {ns}/{key}: {st} {b[:200]!r}")

    def reader(i):
        r = random.Random(a.seed * 100 + i); cl = Client(port)
        while not stop.is_set():
            with lock:
                if not acked:
                    pass
                ks = list(acked.keys())
            if not ks:
                time.sleep(0.05); continue
            k = r.choice(ks)
            with lock:
                vs = [v for v in acked[k] if v[1] is not None]
            if not vs:
                continue
            v, sha, body = r.choice(vs)
            path = f"/v1/objects/{k[0]}/{urllib.parse.quote(k[1], safe='')}?version={v}"
            if r.random() < 0.5 or len(body) < 2:
                t = time.perf_counter(); st, h, b = cl.req("GET", path); dt = (time.perf_counter() - t) * 1e3
                if st == 200 and hashlib.sha256(b).hexdigest() == sha:
                    bump("get_ok"); lat["get"].append(dt)
                elif st == 200:
                    bump("get_mismatch"); errors.append(f"GET {k} v{v}: bytes differ")
                else:
                    bump("get_err"); errors.append(f"GET {k} v{v}: {st}")
            else:
                lo = r.randrange(len(body)); hi = min(len(body) - 1, lo + r.randrange(1, 8192))
                spec = f"bytes={lo}-{hi}" if r.random() < 0.8 else f"bytes=-{hi - lo + 1}"
                want = body[lo:hi + 1] if not spec.startswith("bytes=-") else body[-(hi - lo + 1):]
                st, h, b = cl.req("GET", path, headers={"Range": spec})
                if st == 206 and b == want:
                    bump("range_ok")
                else:
                    bump("range_mismatch"); errors.append(f"RANGE {k} v{v} {spec}: {st}")

    def check_citations(cl, hits, ns_default):
        bad = 0
        for hh in hits:
            if hh.get("text") is None:
                continue
            ns = hh.get("ns") or ns_default
            st, h, b = cl.req("GET", f"/v1/objects/{ns}/{urllib.parse.quote(hh['key'], safe='')}?version={hh['version']}",
                              headers={"Range": f"bytes={hh['offset']}-{hh['offset'] + hh['len'] - 1}"})
            if not (st == 206 and b == hh["text"].encode()):
                bad += 1
        return bad

    queries = []
    qr = random.Random(a.seed + 7)
    for ns in nss:
        for _, b in qr.sample(pool[ns], min(150, len(pool[ns]))):
            w = words_of(b, qr, qr.choice([1, 2, 3]))
            if w:
                queries.append((ns, " ".join(w)))
    for _ in range(50):
        ns = qr.choice(nss); _, b = qr.choice(pool[ns]); w = words_of(b, qr, 2)
        if w:
            queries.append((",".join(nss), " ".join(w)))

    def searcher(i):
        r = random.Random(a.seed * 1000 + i); cl = Client(port)
        while not stop.is_set():
            ns, q = r.choice(queries)
            t = time.perf_counter()
            st, h, b = cl.req("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10}))
            dt = (time.perf_counter() - t) * 1e3
            if st == 200:
                bump("search_ok"); lat["search"].append(dt)
                hits = json.loads(b)["hits"]
                bad = check_citations(cl, hits, ns)
                bump("citations_bad", bad); bump("citations_ok", sum(1 for x in hits if x.get("text") is not None) - bad)
            elif st == 503:
                bump("search_503")
            else:
                bump("search_err"); errors.append(f"SEARCH {ns} {q}: {st}")

    series = []

    def sampler():
        cl = Client(port)
        while not stop.is_set():
            try:
                m = metrics(cl); p = proc_stat(srv.pid)
                series.append({"t": round(time.time() - start, 1), **p, "store_bytes": du(store),
                               **{k: m.get(k) for k in ("nmm_store_seq", "nmm_index_seq", "nmm_merge_debt_groups", "nmm_gc_deferred",
                                                        "nmm_store_obsolete_bytes", "nmm_store_segments", "nmm_write_queue_depth",
                                                        "nmm_http_rejected_overload_total", "nmm_http_rejected_deadline_total")}})
            except Exception as e:
                errors.append(f"sampler: {e}")
            stop.wait(5)

    burst = {"ran": False}

    def burster():
        if stop.wait(a.dur * 0.5):
            return
        burst["ran"] = True; burst["t_start"] = round(time.time() - start, 1)
        end = time.time() + 30

        def one(j):
            r = random.Random(j); cl = Client(port, timeout=30)
            while time.time() < end:
                ns, q = r.choice(queries)
                try:
                    st, h, b = cl.req("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10}))
                except Exception:
                    bump("burst_other"); continue
                if st == 200:
                    bump("burst_ok")
                elif st == 503 and h.get("Retry-After") == "1":
                    bump("burst_503")
                else:
                    bump("burst_other")
        ths = [threading.Thread(target=one, args=(j,)) for j in range(128)]
        # 16 unthrottled writers join the burst (their acknowledged versions are tracked too).
        ths += [threading.Thread(target=writer, args=(100 + j, 0, end)) for j in range(16)]
        for t in ths:
            t.start()
        for t in ths:
            t.join()
        burst["t_end"] = round(time.time() - start, 1)

    ths = [threading.Thread(target=writer, args=(i,)) for i in range(2)] + [threading.Thread(target=reader, args=(i,)) for i in range(2)] + \
          [threading.Thread(target=searcher, args=(i,)) for i in range(2)] + [threading.Thread(target=sampler), threading.Thread(target=burster)]
    for t in ths:
        t.start()
    stop.wait(a.dur)
    stop.set()
    for t in ths:
        t.join()
    load_wall = time.time() - start
    proc_end_load = proc_stat(srv.pid)
    # Drain.
    t_d = time.time(); drained = False
    while time.time() - t_d < 300:
        m = metrics(cl0)
        if m.get("nmm_index_seq") == m.get("nmm_store_seq") and m.get("nmm_merge_debt_groups", 1) == 0 and m.get("nmm_gc_deferred", 1) == 0:
            drained = True; break
        time.sleep(1)
    drain_s = round(time.time() - t_d, 1)
    m_final = metrics(cl0)
    # Every acknowledged version, again.
    final_bad = []; final_checked = 0
    for k, vs in acked.items():
        for v, sha, body in vs:
            if sha is None:
                continue
            st, h, b = cl0.req("GET", f"/v1/objects/{k[0]}/{urllib.parse.quote(k[1], safe='')}?version={v}")
            final_checked += 1
            if not (st == 200 and hashlib.sha256(b).hexdigest() == sha):
                final_bad.append(f"{k} v{v}: {st}")
        live = vs[-1]
        st, h, b = cl0.req("GET", f"/v1/objects/{k[0]}/{urllib.parse.quote(k[1], safe='')}")
        if live[1] is None and st != 404:
            final_bad.append(f"{k}: deleted but {st}")
        if live[1] is not None and not (st == 200 and hashlib.sha256(b).hexdigest() == live[1]):
            final_bad.append(f"{k}: latest differs ({st})")

    def capture(cl, collector=None):
        out = []; bad = 0
        for ns, q in queries:
            p = {"ns": ns, "q": q, "k": 20}
            if collector:
                p["collector"] = collector
            st, h, b = cl.req("GET", "/v1/search?" + urllib.parse.urlencode(p))
            if st != 200:
                out.append({"status": st}); continue
            hits = json.loads(b)["hits"]
            bad += check_citations(cl, hits, ns)
            out.append([[x.get("ns"), x["key"], x["version"], x["offset"], x["len"], x["fragment"], repr(x["score"])] for x in hits])
        return out, bad
    cap_stressed, cit_bad_stressed = capture(cl0)
    cap_reference, _ = capture(cl0, "reference")
    srv.send_signal(signal.SIGTERM); srv.wait(timeout=300)
    v = subprocess.run([a.bin, "verify", "--store", store, "--json"], capture_output=True, text=True)
    vj = json.loads(v.stdout)
    # Independent rebuild from the final manifest.
    rb = os.path.join(a.work, "rebuilt")
    shutil.copytree(store, rb, symlinks=True)
    shutil.rmtree(os.path.join(rb, "index"))
    t_rb = time.time()
    subprocess.run([a.bin, "index", "--store", rb], check=True, capture_output=True)
    rebuild_s = round(time.time() - t_rb, 1)
    port2 = free_port()
    srv2 = subprocess.Popen([a.bin, "serve", "--store", rb, "--listen", f"127.0.0.1:{port2}", "--maintenance-secs", "0"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    cl2 = Client(port2)
    while True:
        try:
            if cl2.req("GET", "/healthz")[0] == 200:
                break
        except Exception:
            time.sleep(0.05)
    cap_rebuilt, cit_bad_rebuilt = capture(cl2)
    srv2.send_signal(signal.SIGTERM); srv2.wait(timeout=120)
    diff_rebuilt = sum(1 for x, y in zip(cap_stressed, cap_rebuilt) if x != y)
    diff_reference = sum(1 for x, y in zip(cap_stressed, cap_reference) if x != y)
    # Cold and warm reopen of the stressed store.
    reopen = {}
    for mode in ("cold", "warm"):
        if mode == "cold":
            subprocess.run(["sync"])
            try:
                open("/proc/sys/vm/drop_caches", "w").write("3\n")
            except OSError:
                reopen["cold_note"] = "drop_caches not permitted"
        port3 = free_port(); t = time.time()
        s3 = subprocess.Popen([a.bin, "serve", "--store", store, "--listen", f"127.0.0.1:{port3}", "--maintenance-secs", "0"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        c3 = Client(port3)
        while True:
            try:
                if c3.req("GET", "/healthz")[0] == 200:
                    break
            except Exception:
                time.sleep(0.01)
        ready = time.time() - t
        ql = []
        for ns, q in queries[:100]:
            tq = time.perf_counter(); c3.req("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10, "refs_only": "1"})); ql.append((time.perf_counter() - tq) * 1e3)
        reopen[mode] = {"ready_s": round(ready, 3), "first100_p50_ms": pct(ql, 0.5), "first100_p99_ms": pct(ql, 0.99), "first100_max_ms": round(max(ql), 2)}
        s3.send_signal(signal.SIGTERM); s3.wait(timeout=120)
    half = [s for s in series if s["t"] >= load_wall / 2]
    first = [s for s in series if s["t"] < load_wall / 2]
    trend = lambda k: {"first_half_max": max((s[k] or 0) for s in first) if first else None, "second_half_max": max((s[k] or 0) for s in half) if half else None}
    total_versions = sum(1 for vs in acked.values() for x in vs if x[1] is not None)
    res = {
        "binary_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "seed": a.seed, "dur_s": a.dur, "load_wall_s": round(load_wall, 1),
        "serve_args": a.serve_args, "corpora": [c[2] for c in corpora], "queries": len(queries),
        "counters": counters, "errors_sample": errors[:20], "errors_total": len(errors),
        "latency_ms": {k: {"n": len(v), "p50": pct(v, 0.5), "p99": pct(v, 0.99), "max": round(max(v), 2) if v else None} for k, v in lat.items()},
        "burst": burst, "drained": drained, "drain_s": drain_s,
        "final": {"acked_versions": total_versions, "keys": len(acked), "checked": final_checked, "bad": len(final_bad), "bad_sample": final_bad[:10],
                  "store_seq": m_final.get("nmm_store_seq"), "segments": m_final.get("nmm_store_segments"), "obsolete_bytes": m_final.get("nmm_store_obsolete_bytes"),
                  "store_bytes_on_disk": du(store), "logical_bytes_put": counters["logical_bytes_put"],
                  "server_write_bytes": proc_end_load["write_bytes"], "server_cpu_s": proc_end_load["cpu_s"], "server_hwm_kib": proc_end_load["hwm_kib"]},
        "verify": {"errors": len(vj.get("errors", [])), "chunks_verified": vj.get("chunks_verified"), "object_versions": vj.get("object_versions"), "orphans": len(vj.get("orphans", []))},
        "rebuild": {"rebuild_s": rebuild_s, "differing_hit_lists_vs_stressed": diff_rebuilt, "stressed_vs_reference_collector": diff_reference,
                    "citation_mismatches_stressed": cit_bad_stressed, "citation_mismatches_rebuilt": cit_bad_rebuilt,
                    "captures_sha256": {"stressed": hashlib.sha256(json.dumps(cap_stressed).encode()).hexdigest(),
                                        "rebuilt": hashlib.sha256(json.dumps(cap_rebuilt).encode()).hexdigest(),
                                        "reference": hashlib.sha256(json.dumps(cap_reference).encode()).hexdigest()}},
        "reopen": reopen,
        "trend": {k: trend(k) for k in ("rss_kib", "fds", "store_bytes", "nmm_store_obsolete_bytes", "nmm_merge_debt_groups", "nmm_store_segments")},
        "series": series,
    }
    c = res["counters"]
    res["checks"] = {
        "no_lost_or_wrong_bytes": c["get_mismatch"] == 0 and c["get_err"] == 0 and c["range_mismatch"] == 0 and not final_bad,
        "citations_byte_exact": c["citations_bad"] == 0 and cit_bad_stressed == 0 and cit_bad_rebuilt == 0,
        "no_unexpected_errors": c["write_err"] == 0 and c["search_err"] == 0 and c["burst_other"] == 0,
        "drained": drained, "verify_clean": res["verify"]["errors"] == 0,
        "rebuild_equal": diff_rebuilt == 0, "reference_equal": diff_reference == 0,
    }
    res["all_checks_pass"] = all(res["checks"].values())
    json.dump(res, open(a.out, "w"), indent=1)
    print(json.dumps({k: res[k] for k in ("checks", "all_checks_pass", "counters", "latency_ms", "final", "rebuild", "reopen", "drain_s")}))
    shutil.rmtree(rb, ignore_errors=True)


main()
