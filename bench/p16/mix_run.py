#!/usr/bin/env python3
"""Phase 1.6: one M1-mix run (the Phase 1.5 R9-3 workload) with attribution, freshness and drain.

The primary statistic is measured exactly as `bench/p15/r9_mix.sh` does it: a fresh `cp -a` of the
source store, `sync`, `nmm serve --threads 8` with the binary's default flags, `/proc/<pid>/io`
`write_bytes` read after `/healthz` answers and again right after `bench/p14/openloop.py` returns
(600 req/s open loop, concurrency 32, P1-C mix: refs-only searches over source,trajs,swezero plus
2 % PUTs, seed 500 + rep). Everything Phase 1.6 adds happens outside that window or only observes:

- a poller reads `/metrics/lite` every 100 ms when the binary has it (seq, index seq, maintenance
  debt, write attribution, phase timers). Binaries without it are not polled during the load.
- drain: after the load, the server keeps running until the index has caught up, GC has nothing
  deferred and the merge planner reports no debt (capped at DRAIN_CAP s). `write_bytes` is read
  again at the end of the drain (the R9-3 validity condition, PHASE1.6_PLAN.md 4.1).

Usage: mix_run.py --bin BIN --src STORE --work DIR --label L --rep N [--dur 300] [--rate 600]
                  [--drain-cap 120] [--env K=V ...] [-- extra serve args]
Prints one JSON line. The per-100 ms timeline is written to WORK/timeline-L-N.jsonl.
"""
import argparse, hashlib, http.client, json, os, shutil, signal, socket, statistics, subprocess, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def write_bytes(pid):
    for line in open(f"/proc/{pid}/io"):
        if line.startswith("write_bytes"):
            return int(line.split()[1])
    raise RuntimeError("no write_bytes")


def get(port, path, timeout=10):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    c.request("GET", path)
    r = c.getresponse()
    return r.status, r.read().decode()


def parse_metrics(text):
    m = {}
    for line in text.splitlines():
        k, _, v = line.rpartition(" ")
        try:
            m[k] = float(v)
        except ValueError:
            pass
    return m


def queries_file(path):
    if os.path.exists(path) and os.path.getsize(path) > 0:
        return
    sys.path.insert(0, os.path.join(ROOT, "bench/p12"))
    from http_search import gen_queries
    out = []
    for j, d in enumerate(["bench-data/source", "bench-data/trajectories", "bench-data/scale/swezero"]):
        out += [x["q"].replace("\n", " ") for x in gen_queries(os.path.join(ROOT, d), 300, 7000 + j)]
    open(path, "w").write("\n".join(q for q in out if q.strip()) + "\n")


def delta(a, b):
    return {k: b[k] - a.get(k, 0) for k in b if ("_total" in k or "_sum" in k) and b[k] - a.get(k, 0) != 0}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--src", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--label", required=True)
    ap.add_argument("--rep", type=int, required=True)
    ap.add_argument("--dur", type=float, default=300)
    ap.add_argument("--rate", type=float, default=600)
    ap.add_argument("--drain-cap", type=float, default=120)
    ap.add_argument("--env", action="append", default=[])
    ap.add_argument("extra", nargs="*")
    a = ap.parse_args()
    os.makedirs(a.work, exist_ok=True)
    qf = os.path.join(a.work, "queries.txt")
    queries_file(qf)
    st = os.path.join(a.work, "store")
    shutil.rmtree(st, ignore_errors=True)
    subprocess.run(["cp", "-a", a.src, st], check=True)
    subprocess.run(["sync"], check=True)
    env = dict(os.environ)
    for kv in a.env:
        k, _, v = kv.partition("=")
        env[k] = v
    port = free_port()
    log = open(os.path.join(a.work, f"server-{a.label}-{a.rep}.log"), "w")
    srv = subprocess.Popen([a.bin, "serve", "--store", st, "--listen", f"127.0.0.1:{port}", "--threads", "8", *a.extra],
                           stdout=log, stderr=log, env=env, cwd=ROOT)
    while True:
        try:
            if get(port, "/healthz")[0] == 200:
                break
        except OSError:
            pass
        if srv.poll() is not None:
            raise SystemExit("server exited")
        time.sleep(0.2)
    io0 = write_bytes(srv.pid)
    lite = False
    try:
        s, body = get(port, "/metrics/lite")
        lite = s == 200
        m0 = parse_metrics(body) if lite else {}
    except OSError:
        m0 = {}
    t0 = time.time()
    timeline = []
    stop = threading.Event()

    def poll():
        while not stop.is_set():
            t = time.time()
            try:
                _, b = get(port, "/metrics/lite", timeout=5)
                m = parse_metrics(b)
                timeline.append({"t": round(t - t0, 3), "seq": m.get("nmm_lite_store_seq"), "iseq": m.get("nmm_lite_index_seq"),
                                 "merges": m.get("nmm_lite_merge_total"), "debt_g": m.get("nmm_merge_debt_groups"),
                                 "debt_b": m.get("nmm_merge_debt_bytes"), "gc_def": m.get("nmm_lite_gc_deferred"),
                                 "maint_us": m.get("nmm_writer_maint_seconds_sum"), "puts": m.get("nmm_lite_put_total")})
            except OSError:
                pass
            stop.wait(max(0.0, 0.1 - (time.time() - t)))

    th = threading.Thread(target=poll, daemon=True)
    if lite:
        th.start()
    ol_out = os.path.join(a.work, f"ol-{a.label}-{a.rep}.json")
    subprocess.run([sys.executable, "-I", os.path.join(ROOT, "bench/p14/openloop.py"), "--port", str(port), "--mode", "open",
                    "--rate", str(a.rate), "--concurrency", "32", "--duration", str(a.dur), "--queries", qf,
                    "--ns", "source,trajs,swezero", "--put-frac", "0.02", "--seed", str(500 + a.rep), "--out", ol_out],
                   check=True, stdout=subprocess.DEVNULL, cwd=ROOT)
    io1 = write_bytes(srv.pid)
    t_load_end = time.time() - t0
    m1 = parse_metrics(get(port, "/metrics/lite")[1]) if lite else {}
    # Drain: until index caught up, GC deferred 0 and no merge debt (or the cap).
    td = time.time()
    drained = False
    while time.time() - td < a.drain_cap:
        if lite:
            m = parse_metrics(get(port, "/metrics/lite")[1])
            ok = (m.get("nmm_lite_index_seq", 0) >= m.get("nmm_lite_store_seq", 1) and m.get("nmm_lite_gc_deferred", 0) == 0
                  and m.get("nmm_merge_debt_groups", 0) == 0)
        else:
            m = parse_metrics(get(port, "/metrics", timeout=60)[1])
            ok = m.get("nmm_index_seq", 0) >= m.get("nmm_store_seq", 1)
        if ok:
            drained = True
            break
        time.sleep(0.5)
    drain_s = time.time() - td
    io2 = write_bytes(srv.pid)
    stop.set()
    m2 = parse_metrics(get(port, "/metrics/lite")[1]) if lite else {}
    full = parse_metrics(get(port, "/metrics", timeout=120)[1])
    srv.send_signal(signal.SIGTERM)
    srv.wait(timeout=300)
    ol = json.load(open(ol_out))
    ol.pop("slow_requests", None)
    put_ok = ol.get("put", {}).get("n")
    # freshness: for each store seq, first time seen in store vs in index
    fresh = {}
    if timeline:
        seen_s, seen_i = {}, {}
        prev_s = prev_i = int(timeline[0]["seq"] or 0)
        for r in timeline:
            s_, i_ = int(r["seq"] or 0), int(r["iseq"] or 0)
            for q in range(prev_s + 1, s_ + 1):
                seen_s.setdefault(q, r["t"])
            for q in range(prev_i + 1, i_ + 1):
                seen_i.setdefault(q, r["t"])
            prev_s, prev_i = max(prev_s, s_), max(prev_i, i_)
        lags = sorted(seen_i[q] - seen_s[q] for q in seen_s if q in seen_i)
        unindexed = [q for q in seen_s if q not in seen_i]
        if lags:
            fresh = {"n": len(lags), "p50_s": round(lags[len(lags) // 2], 3), "p99_s": round(lags[min(len(lags) - 1, int(0.99 * len(lags)))], 3),
                     "max_s": round(lags[-1], 3), "never_indexed": len(unindexed)}
        # maintenance progress: longest stretch with debt > 0 and no merge published (load phase)
        gap = best = 0.0
        last_t = None
        for r in timeline:
            if r["t"] > t_load_end:
                break
            if last_t is not None:
                if (r["debt_g"] or 0) > 0 and r["merges"] == prev_m:
                    gap += r["t"] - last_t
                    best = max(best, gap)
                else:
                    gap = 0.0
            last_t, prev_m = r["t"], r["merges"]
        fresh["max_debt_without_merge_s"] = round(best, 1)
        with open(os.path.join(a.work, f"timeline-{a.label}-{a.rep}.jsonl"), "w") as f:
            for r in timeline:
                f.write(json.dumps(r) + "\n")
    wb, wbd = io1 - io0, io2 - io0
    res = {"rep": a.rep, "label": a.label, "bin": a.bin, "bin_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(),
           "extra": a.extra, "env": a.env, "dur": a.dur, "rate": a.rate,
           "write_bytes": wb, "put_ok": put_ok, "write_bytes_per_put": (wb / put_ok) if put_ok else None,
           "drain_s": round(drain_s, 1), "drained": drained, "write_bytes_drained": wbd,
           "write_bytes_per_put_drained": (wbd / put_ok) if put_ok else None,
           "openloop": ol, "freshness": fresh,
           "attrib_load": delta(m0, m1), "attrib_drain": delta(m1, m2),
           "final": {k: v for k, v in {**full, **m2}.items() if k.startswith(("nmm_store_", "nmm_merge", "nmm_gc_", "nmm_maintenance", "nmm_commit", "nmm_index_seq", "nmm_phase_max", "nmm_writer_maint_max", "nmm_write_wait_max", "nmm_checkpoints"))}}
    print(json.dumps(res))


if __name__ == "__main__":
    main()
