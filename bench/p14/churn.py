#!/usr/bin/env python3
"""Partition-cache churn and budget harness for Phase 1.4 (gates B2-B5).

Extends bench/p12/cache_churn.py (the Phase 1.2/1.3 workload). The query generation and the
default round-robin order are identical to that script (gen_queries per namespace, seeds
3000+j). On top of it, this harness:

- runs the server in its own cgroup v1 memory group (if --cgroup-parent is writable) and reports
  `memory.max_usage_in_bytes` and `memory.stat` (B5);
- reports the process's peak RSS (`VmHWM`) as well as RSS sampled every --sample-every queries;
- polls /v1/stats for the cache budget (`used` vs `limit`, `peak`, rejections) at each sample;
- supports access patterns (roundrobin, uniform, zipf, sequential-burst "bursty",
  "adversarial"), several concurrent clients, a namespace subset, a byte budget
  (NMM_INDEX_CACHE_BYTES), and a time-bounded loop (--duration) for the sustained run (B4);
- optionally runs a no-eviction reference (cache 64, default budget) and counts differing hit
  lists. A 503 (Busy) is recorded as a rejection, not a hit list.

Output is one JSON object. `hits_sha256` is the hash of all hit lists in order. Comparing it
across binaries shows equal results.
"""
import argparse, hashlib, http.client, json, os, random, signal, subprocess, sys, threading, time, urllib.parse
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "p12"))
from http_search import gen_queries, summ  # noqa: E402


def read_kv(path):
    out = {}
    try:
        for line in open(path):
            k, v = line.split()
            out[k] = int(v)
    except OSError:
        pass
    return out


def status_kib(pid, key):
    for line in open(f"/proc/{pid}/status"):
        if line.startswith(key):
            return int(line.split()[1])
    return None


def order(sets, pattern, n_total, seed):
    """Sequence of (ns, q) for the access pattern; `sets[j]` is the query list of namespace j."""
    nsn = len(sets)
    r = random.Random(seed)
    idx = [0] * nsn

    def take(j):
        q = sets[j][idx[j] % len(sets[j])]; idx[j] += 1
        return q
    out = []
    if pattern == "roundrobin":  # Phase 1.3 workload: query i of every namespace, in namespace order
        per = max(len(s) for s in sets)
        for i in range(per):
            for j in range(nsn):
                if i < len(sets[j]):
                    out.append(sets[j][i])
        return out[:n_total] if n_total else out
    n_total = n_total or sum(len(s) for s in sets)
    if pattern == "uniform":
        for _ in range(n_total):
            out.append(take(r.randrange(nsn)))
    elif pattern == "zipf":  # s = 1.1 over namespaces in the given order
        w = [1.0 / (k + 1) ** 1.1 for k in range(nsn)]
        for _ in range(n_total):
            out.append(take(r.choices(range(nsn), weights=w)[0]))
    elif pattern == "bursty":  # runs of 25 queries on one namespace, the next chosen at random
        while len(out) < n_total:
            j = r.randrange(nsn)
            for _ in range(25):
                out.append(take(j))
        out = out[:n_total]
    elif pattern == "adversarial":  # cyclic scan, largest partitions first: every access is the LRU victim
        while len(out) < n_total:
            for j in range(nsn):
                out.append(take(j))
        out = out[:n_total]
    else:
        raise SystemExit(f"unknown pattern {pattern}")
    return out


def run(a, binp, cache_ns, cache_bytes, qs, port, sample, duration, clients, cg_parent, tag):
    env = dict(os.environ, NMM_INDEX_CACHE_NS=str(cache_ns))
    env.pop("NMM_INDEX_CACHE_BYTES", None)
    if cache_bytes:
        env["NMM_INDEX_CACHE_BYTES"] = str(cache_bytes)
    if a.read_only:
        env["NMM_INDEX_READ_ONLY"] = "1"
    cg = None
    if cg_parent:
        cg = os.path.join(cg_parent, f"nmm-{tag}-{os.getpid()}-{port}")
        try:
            os.mkdir(cg)
        except OSError:
            cg = None
    if a.drop_caches:
        subprocess.run(["sync"]); open("/proc/sys/vm/drop_caches", "w").write("1\n")
    cmd = [binp, "serve", "--store", a.store, "--listen", f"127.0.0.1:{port}", "--threads", str(max(8, clients))]
    if cg:
        cmd = ["sh", "-c", f'echo $$ > "{cg}/cgroup.procs" && exec "$@"', "sh"] + cmd
    srv = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
    lat, lat_t, rss, budget_samples, hits, status = [], [], [], [], [None] * len(qs), {}
    lock = threading.Lock()
    try:
        t0 = time.time()
        while True:
            try:
                c = http.client.HTTPConnection("127.0.0.1", port, timeout=5); c.request("GET", "/healthz")
                if c.getresponse().read() == b"ok":
                    break
            except OSError:
                pass
            if time.time() - t0 > 120:
                raise SystemExit("no server")
            time.sleep(0.05)
        start = time.time()
        nxt = [0]
        done = [0]

        def sampler_tick():
            r = status_kib(srv.pid, "VmRSS")
            st = json.loads(http_get(port, "/v1/stats"))["index"]["cache"]
            b = st.get("cache_budget") or {}  # absent on the Phase 1.3 baseline
            budget_samples.append({"t": round(time.time() - start, 2), "q": done[0], "used": b.get("used"), "limit": b.get("limit"),
                                   "peak": b.get("peak"), "rejected": b.get("rejected"), "cached_charge": st.get("cached_charge_bytes"),
                                   "heap": st.get("side_heap_bytes"), "mapped": st.get("side_mapped_bytes")})
            rss.append({"t": round(time.time() - start, 2), "q": done[0], "rss_kib": r})

        def client():
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
            while True:
                with lock:
                    i = nxt[0]; nxt[0] += 1
                if duration:
                    if time.time() - start >= duration:
                        return
                    j = i % len(qs)
                elif i >= len(qs):
                    return
                else:
                    j = i
                ns, q = qs[j]
                t = time.perf_counter()
                conn.request("GET", "/v1/search?" + urllib.parse.urlencode({"ns": ns, "q": q, "k": 10, "refs_only": "1"}))
                resp = conn.getresponse(); body = resp.read(); dt = (time.perf_counter() - t) * 1e3
                with lock:
                    status[resp.status] = status.get(resp.status, 0) + 1
                    if resp.status == 200:
                        lat.append(dt); lat_t.append(time.time() - start)
                        if not duration:
                            hits[j] = [[h["key"], h["version"], h["offset"], round(h["score"], 4)] for h in json.loads(body)["hits"]]
                    elif resp.status != 503:
                        raise SystemExit(f"status {resp.status}: {body[:200]}")
                    done[0] += 1
        ths = [threading.Thread(target=client) for _ in range(clients)]
        for t in ths:
            t.start()
        last, last_t = -1, 0.0
        while any(t.is_alive() for t in ths):
            time.sleep(0.02)
            if (not duration and done[0] // sample != last) or (duration and time.time() - last_t >= 5):
                last, last_t = done[0] // sample, time.time()
                sampler_tick()
        for t in ths:
            t.join()
        sampler_tick()
        hwm = status_kib(srv.pid, "VmHWM")
        # Phase 1 closure (R-23 diagnostics): the server's storage I/O during the run.
        sio = {l.split(":")[0]: int(l.split(":")[1]) for l in open(f"/proc/{srv.pid}/io")}
        final = json.loads(http_get(port, "/v1/stats"))["index"]["cache"]
        cgs = None
        if cg:
            cgs = {"max_usage_bytes": int(open(f"{cg}/memory.max_usage_in_bytes").read()),
                   "stat": {k: v for k, v in read_kv(f"{cg}/memory.stat").items() if k in ("rss", "cache", "mapped_file", "total_rss", "total_cache", "total_mapped_file")}}
        over = sum(1 for s in budget_samples if s["used"] is not None and s["used"] > s["limit"])
        return {"latency": summ(lat) if lat else None, "status": {str(k): v for k, v in status.items()}, "vm_hwm_kib": hwm,
                "rss_samples": rss, "budget_samples": budget_samples, "budget_over_limit_samples": over, "final_cache_stats": final,
                "cgroup": cgs, "hits": hits, "wall_s": round(time.time() - start, 2),
                "server_io": {k: sio[k] for k in ("read_bytes", "write_bytes", "rchar", "wchar")},
                "lat_series": [[round(x, 2), round(y, 3)] for x, y in zip(lat_t, lat)] if duration else None}
    finally:
        srv.send_signal(signal.SIGTERM); srv.wait(timeout=120)
        if cg:
            try:
                os.rmdir(cg)
            except OSError:
                pass


def http_get(port, path):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=60); c.request("GET", path)
    return c.getresponse().read()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--store", required=True)
    ap.add_argument("--cache", type=int, default=2); ap.add_argument("--cache-bytes", type=int, default=0)
    ap.add_argument("--corpus", action="append", required=True); ap.add_argument("--per-ns", type=int, default=150)
    ap.add_argument("--pattern", default="roundrobin"); ap.add_argument("--queries", type=int, default=0)
    ap.add_argument("--ns-subset", default="", help="comma-separated namespaces to use, in this order")
    ap.add_argument("--clients", type=int, default=1); ap.add_argument("--duration", type=float, default=0)
    ap.add_argument("--sample-every", type=int, default=100); ap.add_argument("--reference", action="store_true")
    ap.add_argument("--cgroup-parent", default=""); ap.add_argument("--drop-caches", action="store_true")
    ap.add_argument("--read-only", action="store_true"); ap.add_argument("--port", type=int, default=7793)
    ap.add_argument("--seed", type=int, default=14); ap.add_argument("--out", required=True)
    a = ap.parse_args()
    corp = [c.split("=", 1) for c in a.corpus]
    if a.ns_subset:
        want = a.ns_subset.split(",")
        corp = sorted([c for c in corp if c[0] in want], key=lambda c: want.index(c[0]))
    sets = [[(ns, x["q"]) for x in gen_queries(d, a.per_ns, 3000 + j)] for j, (ns, d) in enumerate(corp)]
    qs = order(sets, a.pattern, a.queries, a.seed)
    res = run(a, a.bin, a.cache, a.cache_bytes, qs, a.port, a.sample_every, a.duration, a.clients, a.cgroup_parent, "churn")
    out = {"bin": a.bin, "bin_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "store": a.store,
           "cache_ns": a.cache, "cache_bytes": a.cache_bytes, "pattern": a.pattern, "clients": a.clients,
           "namespaces": [c[0] for c in corp], "queries": len(qs), "duration_s": a.duration}
    hl = res.pop("hits")
    out["hits_sha256"] = hashlib.sha256(json.dumps(hl).encode()).hexdigest() if not a.duration else None
    out["churn"] = res
    if a.reference:
        ref = run(a, a.bin, 64, 0, qs, a.port + 1, a.sample_every, 0, 1, a.cgroup_parent, "ref")
        rh = ref.pop("hits")
        out["reference_cache64"] = {k: ref[k] for k in ("latency", "vm_hwm_kib", "status", "cgroup")}
        out["differing_hit_lists"] = sum(1 for x, y in zip(hl, rh) if x is not None and x != y)
        out["rejected_in_churn"] = sum(1 for x in hl if x is None)
    json.dump(out, open(a.out, "w"), indent=1)
    lat = res["latency"] or {}
    print(json.dumps({"pattern": a.pattern, "cache_bytes": a.cache_bytes, "queries": len(qs), "p50": lat.get("p50_ms"), "p95": lat.get("p95_ms"),
                      "p99": lat.get("p99_ms"), "hwm_mib": (res["vm_hwm_kib"] or 0) // 1024, "status": res["status"],
                      "budget_peak_mib": (res["final_cache_stats"].get("cache_budget") or {}).get("peak", 0) / 2**20, "over": res["budget_over_limit_samples"],
                      "diff": out.get("differing_hit_lists"),
                      "cg_max_mib": (res["cgroup"] or {}).get("max_usage_bytes", 0) / 2**20}))


main()
