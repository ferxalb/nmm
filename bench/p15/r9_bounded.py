#!/usr/bin/env python3
"""Phase 1.5 R9-2: obsolete storage stays bounded under sustained writes with maintenance on.

One client PUTs `size`-byte random objects at `rate` per second (one keep-alive connection,
so each PUT is its own group commit) for `duration` seconds into an empty store served with
`--gc-grace-secs GRACE --maintenance-secs INTERVAL`. Every 2 s it samples /metrics.

The bound (written before the run, from the configuration and the measured input rate):
everything obsolete must have become obsolete within the last `grace + 2 * interval` seconds
(the grace period plus up to one maintenance interval until the next GC notices it and one more
for GC catch-up), except the `keep_manifests` newest manifests, which GC keeps regardless.
What becomes obsolete per second is at most:

  - the segment bytes written per second (new segments, merge outputs), because every obsolete
    segment was once written; plus
  - the manifest bytes written per second, because every obsolete manifest was once written.

So obsolete_bytes <= (grace + 2 * interval) * written_bytes_per_s + keep_manifests * max_manifest_bytes,
where written_bytes_per_s is bounded from the client side:
rate * ((1 + rewrites) * size + max_manifest_bytes), one segment and one manifest per commit,
and each payload byte rewritten by merges at most rewrites = ceil(log_fanout(small_bytes / size))
times before its segment is no longer small (serve defaults: small_bytes 8 MiB, fanout 8). The run passes if, after an equilibrium start of 2 * (grace + interval), every sample
is within the bound, total growth over that window is within 10 % of live growth (growth is
attributable to live data), and obsolete bytes do not trend upward
(the last third's mean is within 25 % of the middle third's mean).

Usage: r9_bounded.py BIN STORE DURATION RATE SIZE GRACE INTERVAL KEEP
Prints one JSON object (samples included).
"""
import http.client, json, math, os, signal, socket, subprocess, sys, threading, time

SMALL_BYTES, FANOUT = 8 << 20, 8  # `nmm merge` / serve defaults (MergeOptions)


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def metrics(port):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    c.request("GET", "/metrics")
    out = {}
    for line in c.getresponse().read().decode().splitlines():
        k, _, v = line.partition(" ")
        try:
            out[k] = float(v)
        except ValueError:
            pass
    return out


def main():
    binp, store = sys.argv[1], sys.argv[2]
    dur, rate, size, grace, interval, keep = float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5]), float(sys.argv[6]), float(sys.argv[7]), int(sys.argv[8])
    subprocess.run(["rm", "-rf", store], check=True)
    subprocess.run([binp, "init", "--store", store], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    port = free_port()
    log = open(store + ".serve.log", "w")
    p = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--gc-grace-secs", str(int(grace)),
                          "--maintenance-secs", str(int(interval)), "--keep-manifests", str(keep)], stdout=log, stderr=log)
    t0 = time.time()
    while True:
        try:
            if metrics(port):
                break
        except OSError:
            pass
        if time.time() - t0 > 60:
            raise SystemExit("server did not start")
        time.sleep(0.05)
    stop = threading.Event()
    stats = {"ok": 0, "err": 0}

    def writer():
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        start = time.perf_counter()
        i = 0
        while not stop.is_set():
            due = start + i / rate
            now = time.perf_counter()
            if due > now:
                time.sleep(due - now)
            conn.request("PUT", f"/v1/objects/ns/k{i:08d}", body=os.urandom(size))
            r = conn.getresponse()
            r.read()
            stats["ok" if r.status == 200 else "err"] += 1
            i += 1

    th = threading.Thread(target=writer, daemon=True)
    start = time.time()
    th.start()
    samples = []
    max_manifest = 0
    while time.time() - start < dur:
        time.sleep(2)
        m = metrics(port)
        md = os.path.join(store, "manifest")
        names = sorted(os.listdir(md))
        if names:
            try:
                max_manifest = max(max_manifest, os.path.getsize(os.path.join(md, names[-1])))
            except FileNotFoundError:
                pass
        samples.append({"t": round(time.time() - start, 2), **{k: m.get(k) for k in (
            "nmm_store_total_bytes", "nmm_store_live_bytes", "nmm_store_obsolete_bytes", "nmm_store_manifests",
            "nmm_store_manifest_bytes", "nmm_store_segment_files", "nmm_store_segments", "nmm_gc_deferred",
            "nmm_maintenance_runs_total", "nmm_maintenance_errors_total", "nmm_merge_total")}})
    stop.set()
    th.join(timeout=30)
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=120)

    eq = 2 * (grace + interval)
    win = [s for s in samples if s["t"] >= eq and s["nmm_store_total_bytes"] is not None]
    res = {"bin": binp, "duration_s": dur, "rate": rate, "size": size, "grace_s": grace, "interval_s": interval,
           "keep_manifests": keep, "puts_ok": stats["ok"], "puts_err": stats["err"], "max_manifest_bytes": max_manifest,
           "equilibrium_start_s": eq, "samples": samples}
    if len(win) >= 3:
        a, b = win[0], win[-1]
        dt = b["t"] - a["t"]
        live_growth = b["nmm_store_live_bytes"] - a["nmm_store_live_bytes"]
        obs_change = b["nmm_store_obsolete_bytes"] - a["nmm_store_obsolete_bytes"]
        total_growth = b["nmm_store_total_bytes"] - a["nmm_store_total_bytes"]
        # Bytes written per second, from the samples: growth of everything ever written in the
        # window is live growth + obsolete change + what GC deleted. GC deletions are not in the
        # samples, so use an upper estimate from the client side instead: payload rate plus
        # manifest bytes per commit (one manifest per commit), doubled for merge rewrites.
        rewrites = math.ceil(math.log(SMALL_BYTES / size, FANOUT)) if size < SMALL_BYTES else 0
        written_per_s = rate * ((1 + rewrites) * size + max_manifest)
        bound = (grace + 2 * interval) * written_per_s + keep * max_manifest
        worst = max(s["nmm_store_obsolete_bytes"] for s in win)
        n3 = len(win) // 3
        mid = [s["nmm_store_obsolete_bytes"] for s in win[n3:2 * n3]] or [0]
        last = [s["nmm_store_obsolete_bytes"] for s in win[2 * n3:]] or [0]
        mid_mean, last_mean = sum(mid) / len(mid), sum(last) / len(last)
        res.update({
            "window_s": round(dt, 1), "live_growth": live_growth, "obsolete_change": obs_change, "total_growth": total_growth,
            "merge_rewrites_bound": rewrites, "written_bytes_per_s_bound": written_per_s, "obsolete_bound": bound, "obsolete_max": worst,
            "obsolete_mid_mean": mid_mean, "obsolete_last_mean": last_mean,
            "within_bound": worst <= bound,
            "growth_attributable_to_live": abs(total_growth - live_growth) <= 0.10 * max(live_growth, 1),
            "no_upward_trend": last_mean <= 1.25 * mid_mean + keep * max_manifest,
            "errors_none": stats["err"] == 0 and (b["nmm_maintenance_errors_total"] or 0) == 0,
        })
        res["pass"] = all(res[k] for k in ("within_bound", "growth_attributable_to_live", "no_upward_trend", "errors_none"))
    print(json.dumps(res))


if __name__ == "__main__":
    main()
