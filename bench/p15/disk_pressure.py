#!/usr/bin/env python3
"""Phase 1.5 R9-4 / V3: disk pressure and failed I/O against a running `nmm serve`.

Writes incompressible objects from several clients into a store on a small filesystem (a
tmpfs mounted by the caller), with maintenance on (merges after 4 commits, GC with a 3 s grace)
and the free-space reserve disabled (`--min-free-bytes 0`), so that commits, merges and GC meet
a real ENOSPC. Optionally NMM_FAULT injects an error (EIO or ENOSPC) at a named point.

Each response is recorded with its status and `X-NMM-Outcome`. Afterwards the server is stopped,
and a fresh server (no faults) is started on the same store. The run then checks:
  - every acknowledged PUT reads back byte-exact (sha256), so no acknowledged write was lost;
  - every response other than 200 carries an explicit outcome (rejected / aborted /
    indeterminate), so no failure is silent;
  - `nmm verify` (deep) is clean before and after an offline `nmm gc` (no dangling reference,
    no corrupt segment);
  - an indeterminate or aborted PUT is either fully readable or absent, never partial;
  - after the load, once GC's grace period has passed, writes are accepted again (recovery).

The server's log file is deliberately on the same full filesystem.

Usage: disk_pressure.py BIN STORE_DIR ATTEMPTS SIZE [--fault SPEC] [--label L]
Prints one JSON object with "pass".
"""
import argparse, hashlib, http.client, json, os, shutil, signal, socket, subprocess, threading, time


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def start(binp, store, extra, env):
    port = free_port()
    log = open(store.rstrip("/") + ".serve.log", "a")
    p = subprocess.Popen([binp, "serve", "--store", store, "--listen", f"127.0.0.1:{port}", "--threads", "4", *extra],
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
        if p.poll() is not None or time.time() - t0 > 60:
            raise SystemExit(f"server did not start (rc {p.poll()})")
        time.sleep(0.05)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("bin")
    ap.add_argument("store")
    ap.add_argument("attempts", type=int)
    ap.add_argument("size", type=int)
    ap.add_argument("--fault", default="")
    ap.add_argument("--label", default="enospc")
    ap.add_argument("--clients", type=int, default=4)
    a = ap.parse_args()
    shutil.rmtree(a.store, ignore_errors=True)
    subprocess.run([a.bin, "init", "--store", a.store], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    env = dict(os.environ)
    if a.fault:
        env["NMM_FAULT"] = a.fault
    extra = ["--min-free-bytes", "0", "--maintenance-secs", "1", "--gc-grace-secs", "3", "--merge-every-commits", "4",
             "--merge-max-input-bytes", str(2 << 20), "--keep-manifests", "2", "--checkpoint-every", "10"]
    p, port = start(a.bin, a.store, extra, env)
    lock = threading.Lock()
    acked, other = {}, {}
    statuses = {}
    unexplained = []
    nxt = [0]

    def client(ci):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        while True:
            with lock:
                i = nxt[0]
                nxt[0] += 1
            if i >= a.attempts:
                return
            body = os.urandom(a.size)
            key = f"k{i:06d}"
            try:
                conn.request("PUT", f"/v1/objects/ns/{key}", body=body)
                r = conn.getresponse()
                rb = r.read()
                st, oc = r.status, r.getheader("X-NMM-Outcome")
            except OSError as e:
                st, oc, rb = "conn_error", None, str(e).encode()
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
            with lock:
                statuses[f"{st}/{oc}"] = statuses.get(f"{st}/{oc}", 0) + 1
                h = hashlib.sha256(body).hexdigest()
                if st == 200:
                    acked[key] = h
                else:
                    other[key] = (st, oc, h)
                    if oc not in ("rejected", "aborted", "indeterminate"):
                        unexplained.append((key, st, oc, rb[:200].decode(errors="replace")))

    ths = [threading.Thread(target=client, args=(i,)) for i in range(a.clients)]
    t0 = time.time()
    for t in ths:
        t.start()
    for t in ths:
        t.join()
    load_s = time.time() - t0
    # Recovery: after the grace period, GC frees the merge inputs and writes succeed again.
    time.sleep(8)
    recovery = {}
    rconn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    for j in range(40):
        body = os.urandom(a.size // 4)
        key = f"r{j:04d}"
        try:
            rconn.request("PUT", f"/v1/objects/ns/{key}", body=body)
            r = rconn.getresponse()
            r.read()
            st, oc = r.status, r.getheader("X-NMM-Outcome")
        except OSError:
            st, oc = "conn_error", None
            rconn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        recovery[f"{st}/{oc}"] = recovery.get(f"{st}/{oc}", 0) + 1
        h = hashlib.sha256(body).hexdigest()
        if st == 200:
            acked[key] = h
        else:
            other[key] = (st, oc, h)
            if oc not in ("rejected", "aborted", "indeterminate"):
                unexplained.append((key, st, oc, ""))
        time.sleep(0.1)
    alive = p.poll() is None
    try:
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        c.request("GET", "/metrics")
        met = {}
        for line in c.getresponse().read().decode().splitlines():
            k, _, v = line.partition(" ")
            try:
                met[k] = float(v)
            except ValueError:
                pass
    except OSError:
        met = {}
    if alive:
        p.send_signal(signal.SIGTERM)
        try:
            p.wait(timeout=60)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
    # Fresh server, no faults.
    env.pop("NMM_FAULT", None)
    p2, port2 = start(a.bin, a.store, ["--maintenance-secs", "0", "--min-free-bytes", "0"], env)
    conn = http.client.HTTPConnection("127.0.0.1", port2, timeout=120)
    lost, partial, ambiguous_present, ambiguous_absent = [], [], 0, 0

    def get(key):
        conn.request("GET", f"/v1/objects/ns/{key}")
        r = conn.getresponse()
        return r.status, r.read()

    for key, h in acked.items():
        st, b = get(key)
        if st != 200 or hashlib.sha256(b).hexdigest() != h:
            lost.append(key)
    for key, (st0, oc, h) in other.items():
        st, b = get(key)
        if st == 200:
            if hashlib.sha256(b).hexdigest() != h:
                partial.append(key)
            else:
                ambiguous_present += 1
        else:
            ambiguous_absent += 1
    p2.send_signal(signal.SIGTERM)
    p2.wait(timeout=60)
    v1 = subprocess.run([a.bin, "verify", "--store", a.store], capture_output=True, text=True)
    g = subprocess.run([a.bin, "gc", "--store", a.store, "--grace-secs", "0"], capture_output=True, text=True)
    v2 = subprocess.run([a.bin, "verify", "--store", a.store], capture_output=True, text=True)
    fs = shutil.disk_usage(a.store)
    res = {"label": a.label, "fault": a.fault, "attempts": a.attempts, "size": a.size, "load_s": round(load_s, 1),
           "server_alive_after_load": alive, "statuses": statuses, "recovery_statuses": recovery, "acked": len(acked), "not_acked": len(other),
           "lost_acked": len(lost), "lost_examples": lost[:5], "partial": len(partial),
           "not_acked_present": ambiguous_present, "not_acked_absent": ambiguous_absent,
           "unexplained_failures": len(unexplained), "unexplained_examples": unexplained[:5],
           "verify_rc": v1.returncode, "gc_rc": g.returncode, "verify_after_gc_rc": v2.returncode,
           "verify_tail": (v1.stdout + v1.stderr)[-300:], "verify_after_gc_tail": (v2.stdout + v2.stderr)[-300:],
           "fs_free_bytes_end": fs.free,
           "metrics": {k: v for k, v in met.items() if k.startswith(("nmm_merge", "nmm_gc", "nmm_maintenance", "nmm_http_rejected_storage",
                                                                     "nmm_store_", "nmm_reconcile", "nmm_commit", "nmm_disk"))}}
    res["pass"] = (alive and recovery.get("200/None", 0) > 0 and not lost and not partial and not unexplained and v1.returncode == 0 and v2.returncode == 0
                   and g.returncode == 0)
    print(json.dumps(res))


if __name__ == "__main__":
    main()
