#!/usr/bin/env python3
"""Phase 1.5 V1: sustained mixed read/write load with automatic maintenance.

Serves a copy of a store (default flags, i.e. maintenance on) and, for DURATION seconds, runs
open-loop writers (unique keys, random bodies, sha256 recorded for every 200) and searchers
(refs-only searches across the store's namespaces and the soak namespace) at fixed rates. Every
30 s it samples VmRSS/VmHWM and /metrics.

Checks at the end (V1 criteria, PHASE1.5_PLAN.md):
  - 0 acknowledged-write loss: every acknowledged PUT reads back byte-exact after a restart;
  - bounded obsolete storage: obsolete bytes in the last third do not trend above the middle
    third (+25 %), as in R9-2;
  - RSS growth from the 10-20 % window to the last 10 % <= 64 MiB;
  - no status other than 200 / 503 on searches and 200 / 503 / 507 on writes, and every non-200
    write carries an outcome;
  - `nmm verify` clean after the run.
The duration is reported as is. Only a run of at least 24 h yields a V1 status (PASS or FAIL).
A shorter run reports "status": "NOT-A-V1-RESULT" whatever its criteria show; Phase 1.5 does
not accept an abbreviated soak as V1 evidence (PHASE1.5_PLAN.md amendment M2). The external
procedure is in docs/V1_ENDURANCE_HANDOFF.md.

Usage: soak.py BIN STORE DURATION_S [--write-rate R] [--search-rate R] [--size B] [--ns a,b,c]
"""
import argparse, hashlib, http.client, json, os, random, signal, socket, subprocess, threading, time, urllib.parse


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def status(pid):
    out = {}
    for line in open(f"/proc/{pid}/status"):
        k, _, v = line.partition(":")
        if k in ("VmRSS", "VmHWM"):
            out[k] = int(v.split()[0])
    return out


def metrics(port):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    c.request("GET", "/metrics")
    out = {}
    for line in c.getresponse().read().decode().splitlines():
        k, _, v = line.partition(" ")
        try:
            out[k] = float(v)
        except ValueError:
            pass
    return out


def start(binp, store, extra=()):
    port = free_port()
    log = open(store.rstrip("/") + ".serve.log", "a")
    p = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--threads", "8", *extra], stdout=log, stderr=log)
    t0 = time.time()
    while True:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/healthz")
            if c.getresponse().status == 200:
                return p, port
        except OSError:
            pass
        if time.time() - t0 > 300:
            raise SystemExit("server did not start")
        time.sleep(0.2)


WORDS = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quebec romeo".split()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("bin")
    ap.add_argument("store")
    ap.add_argument("duration", type=float)
    ap.add_argument("--write-rate", type=float, default=40)
    ap.add_argument("--search-rate", type=float, default=200)
    ap.add_argument("--size", type=int, default=4096)
    ap.add_argument("--ns", default="source,trajs,swezero")
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    p, port = start(a.bin, a.store)
    stop = threading.Event()
    lock = threading.Lock()
    acked = {}
    counts = {"put": {}, "search": {}, "put_no_outcome": 0, "exceptions": 0}

    def bump(kind, st):
        with lock:
            counts[kind][str(st)] = counts[kind].get(str(st), 0) + 1

    def writer(wi, nthreads):
        r = random.Random(wi)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        t0 = time.perf_counter()
        i = 0
        while not stop.is_set():
            due = t0 + i * nthreads / a.write_rate
            now = time.perf_counter()
            if due > now:
                time.sleep(min(due - now, 0.5))
                continue
            body = (" ".join(r.choice(WORDS) for _ in range(a.size // 7)) + f" soak{wi}x{i}\n").encode()[:a.size]
            key = f"w{wi}-{i:08d}"
            try:
                conn.request("PUT", f"/v1/objects/soak/{key}", body=body)
                resp = conn.getresponse()
                resp.read()
                st, oc = resp.status, resp.getheader("X-NMM-Outcome")
            except OSError:
                with lock:
                    counts["exceptions"] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
                i += 1
                continue
            bump("put", st)
            with lock:
                if st == 200:
                    acked[key] = hashlib.sha256(body).hexdigest()
                elif not oc:
                    counts["put_no_outcome"] += 1
            i += 1

    nss = a.ns.split(",") + ["soak"]

    def searcher(si, nthreads):
        r = random.Random(1000 + si)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        t0 = time.perf_counter()
        i = 0
        while not stop.is_set():
            due = t0 + i * nthreads / a.search_rate
            now = time.perf_counter()
            if due > now:
                time.sleep(min(due - now, 0.5))
                continue
            q = {"ns": r.choice(nss), "q": " ".join(r.choice(WORDS) for _ in range(2)), "k": 10, "refs_only": "1"}
            try:
                conn.request("GET", "/v1/search?" + urllib.parse.urlencode(q))
                resp = conn.getresponse()
                resp.read()
                bump("search", resp.status)
            except OSError:
                with lock:
                    counts["exceptions"] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
            i += 1

    nw, ns_ = 2, 4
    ths = [threading.Thread(target=writer, args=(i, nw), daemon=True) for i in range(nw)]
    ths += [threading.Thread(target=searcher, args=(i, ns_), daemon=True) for i in range(ns_)]
    t_start = time.time()
    for t in ths:
        t.start()
    samples = []
    while time.time() - t_start < a.duration:
        time.sleep(30)
        try:
            m = metrics(port)
        except OSError:
            m = {}
        samples.append({"t": round(time.time() - t_start, 1), **status(p.pid),
                        **{k: m.get(k) for k in ("nmm_store_total_bytes", "nmm_store_live_bytes", "nmm_store_obsolete_bytes",
                                                 "nmm_store_manifests", "nmm_store_segments", "nmm_store_segment_files",
                                                 "nmm_maintenance_errors_total", "nmm_merge_total", "nmm_gc_deferred",
                                                 "nmm_index_seq", "nmm_store_seq")}})
        with open(a.out + ".partial", "w") as f:
            json.dump({"samples": samples, "counts": counts, "acked": len(acked)}, f)
    stop.set()
    for t in ths:
        t.join(timeout=60)
    dur = time.time() - t_start
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=300)
    p2, port2 = start(a.bin, a.store, ["--maintenance-secs", "0"])
    conn = http.client.HTTPConnection("127.0.0.1", port2, timeout=120)
    lost = 0
    for key, h in acked.items():
        conn.request("GET", f"/v1/objects/soak/{key}")
        r = conn.getresponse()
        b = r.read()
        if r.status != 200 or hashlib.sha256(b).hexdigest() != h:
            lost += 1
    p2.send_signal(signal.SIGTERM)
    p2.wait(timeout=300)
    v = subprocess.run([a.bin, "verify", "--store", a.store], capture_output=True, text=True)
    n = len(samples)
    w1 = [s["VmRSS"] for s in samples if 0.1 * dur <= s["t"] <= 0.2 * dur]
    w2 = [s["VmRSS"] for s in samples if s["t"] >= 0.9 * dur]
    rss_growth_kib = (max(w2) - min(w1)) if w1 and w2 else None
    third = n // 3
    mid = [s["nmm_store_obsolete_bytes"] or 0 for s in samples[third:2 * third]] or [0]
    last = [s["nmm_store_obsolete_bytes"] or 0 for s in samples[2 * third:]] or [0]
    bad = {k: v for k, v in counts["search"].items() if k not in ("200", "503")}
    bad.update({f"put:{k}": v for k, v in counts["put"].items() if k not in ("200", "503", "507")})
    res = {"bin": a.bin, "duration_s": round(dur, 1), "write_rate": a.write_rate, "search_rate": a.search_rate, "size": a.size,
           "counts": counts, "acked": len(acked), "lost_acked": lost, "rss_growth_kib": rss_growth_kib,
           "obsolete_mid_mean": sum(mid) / len(mid), "obsolete_last_mean": sum(last) / len(last),
           "verify_rc": v.returncode, "verify_tail": (v.stdout + v.stderr)[-300:], "unexpected_statuses": bad, "samples": samples}
    ok = (lost == 0 and rss_growth_kib is not None and rss_growth_kib <= 64 * 1024 and res["obsolete_last_mean"] <= 1.25 * res["obsolete_mid_mean"] + (8 << 20)
          and not bad and counts["put_no_outcome"] == 0 and counts["exceptions"] == 0 and v.returncode == 0)
    res["criteria_met"] = ok
    res["status"] = ("PASS" if ok else "FAIL") if dur >= 24 * 3600 else "NOT-A-V1-RESULT"
    json.dump(res, open(a.out, "w"), indent=1)
    print(json.dumps({k: v for k, v in res.items() if k != "samples"}))


if __name__ == "__main__":
    main()
