#!/usr/bin/env python3
"""Process-crash durability test for NMM (Phase 0).

Two scenarios, each repeated for several rounds with randomized kill points:

A. `nmm serve` under concurrent PUT load is killed with SIGKILL at a random moment.
   Invariant: every PUT that received HTTP 200 (acknowledged) is present after restart with
   byte-identical content; `nmm verify` (deep) reports no errors.

B. `nmm put <dir>` (one atomic commit of many files) is killed with SIGKILL mid-ingest.
   Invariant: either all files of that put are visible or none are; verify reports no errors.

Not covered (documented in docs/ARCHITECTURE.md): power loss / lost unsynced writes below the
filesystem, which requires a VFS/FS-level fault simulator.

Usage: bench/crash_test.py [--rounds N] [--seed S] [--bin target/release/nmm]
"""
import argparse, hashlib, json, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import urllib.request, urllib.error

def http(method, url, data=None, timeout=30):
    req = urllib.request.Request(url, data=data, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.status, r.read()

def wait_ready(port, proc, timeout=10):
    t0 = time.time()
    while time.time() - t0 < timeout:
        if proc.poll() is not None:
            raise RuntimeError("server exited early")
        try:
            if http("GET", f"http://127.0.0.1:{port}/healthz", timeout=1)[0] == 200:
                return
        except Exception:
            time.sleep(0.05)
    raise RuntimeError("server not ready")

def content(rng, n):
    # Mix of compressible and random bytes so frames take both codec paths.
    words = b"agent memory tool call result context budget segment manifest commit ".split()
    out = bytearray()
    while len(out) < n:
        if rng.random() < 0.5:
            out += b" ".join(rng.choice(words) for _ in range(64)) + b"\n"
        else:
            out += rng.randbytes(256)
    return bytes(out[:n])

def verify(bin_, store):
    r = subprocess.run([bin_, "--store", store, "verify", "--json"], capture_output=True, text=True)
    rep = json.loads(r.stdout)
    return rep

def scenario_a(bin_, rng, rounds):
    store = tempfile.mkdtemp(prefix="nmm-crash-a-")
    shutil.rmtree(store)
    subprocess.run([bin_, "--store", store, "init"], check=True, capture_output=True)
    acked = {}  # (ns,key) -> sha256
    results = []
    port = 17800 + rng.randrange(1000)
    for rnd in range(rounds):
        proc = subprocess.Popen([bin_, "--store", store, "serve", "--listen", f"127.0.0.1:{port}", "--threads", "8"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_ready(port, proc)
        # 1. Check every previously acknowledged write survived the previous kill.
        lost = 0
        for (ns, key), h in acked.items():
            try:
                st, body = http("GET", f"http://127.0.0.1:{port}/v1/objects/{ns}/{key}")
                if hashlib.sha256(body).hexdigest() != h:
                    lost += 1
            except urllib.error.HTTPError:
                lost += 1
        # 2. Concurrent writers; record acks.
        stop = threading.Event()
        lock = threading.Lock()
        sent = [0]
        def writer(tid):
            wr = random.Random(rng.random())
            i = 0
            while not stop.is_set():
                key = f"r{rnd}-t{tid}-{i}"
                data = content(wr, wr.choice([100, 5000, 70000, 400000, 2000000]))
                try:
                    st, _ = http("PUT", f"http://127.0.0.1:{port}/v1/objects/crash/{key}", data)
                    if st == 200:
                        with lock:
                            acked[("crash", key)] = hashlib.sha256(data).hexdigest()
                except Exception:
                    pass
                with lock:
                    sent[0] += 1
                i += 1
        ts = [threading.Thread(target=writer, args=(t,)) for t in range(6)]
        for t in ts: t.start()
        time.sleep(rng.uniform(0.3, 2.0))
        os.kill(proc.pid, signal.SIGKILL)
        proc.wait()
        stop.set()
        for t in ts: t.join()
        rep = verify(bin_, store)
        results.append({"round": rnd, "previously_acked_checked": len(acked), "lost_acked": lost,
                        "requests_sent": sent[0], "verify_errors": len(rep["errors"]), "orphans": len(rep["orphans"])})
        print(json.dumps(results[-1]), file=sys.stderr)
    # Final check after last kill.
    proc = subprocess.Popen([bin_, "--store", store, "serve", "--listen", f"127.0.0.1:{port}"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    wait_ready(port, proc)
    lost = 0
    for (ns, key), h in acked.items():
        try:
            _, body = http("GET", f"http://127.0.0.1:{port}/v1/objects/{ns}/{key}")
            lost += hashlib.sha256(body).hexdigest() != h
        except urllib.error.HTTPError:
            lost += 1
    proc.send_signal(signal.SIGTERM); proc.wait()
    shutil.rmtree(store)
    return {"rounds": results, "final_acked": len(acked), "final_lost_acked": lost}

def scenario_b(bin_, rng, rounds):
    store = tempfile.mkdtemp(prefix="nmm-crash-b-")
    shutil.rmtree(store)
    subprocess.run([bin_, "--store", store, "init"], check=True, capture_output=True)
    src = tempfile.mkdtemp(prefix="nmm-crash-src-")
    results = []
    for rnd in range(rounds):
        # Fresh content every round, so the put does real (non-deduplicated) work when killed.
        for i in range(120):
            with open(os.path.join(src, f"f{i:03}.bin"), "wb") as f:
                f.write(content(rng, rng.choice([1000, 300000, 3000000])))
        p = subprocess.Popen([bin_, "--store", store, "put", f"b{rnd}", src, "--no-index"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rng.uniform(0.003, 0.12))  # Phase 1: the pipelined put is fast; shorter delays keep kills landing mid-ingest
        killed = p.poll() is None
        if killed:
            os.kill(p.pid, signal.SIGKILL)
        p.wait()
        ls = subprocess.run([bin_, "--store", store, "ls", f"b{rnd}"], capture_output=True, text=True).stdout.strip().splitlines()
        rep = verify(bin_, store)
        atomic = len(ls) in (0, 120)
        results.append({"round": rnd, "killed": killed, "visible_files": len(ls), "atomic": atomic, "verify_errors": len(rep["errors"]), "orphans": len(rep["orphans"])})
        print(json.dumps(results[-1]), file=sys.stderr)
    shutil.rmtree(store); shutil.rmtree(src)
    return {"rounds": results, "all_atomic": all(r["atomic"] for r in results), "all_verified": all(r["verify_errors"] == 0 for r in results)}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rounds", type=int, default=10)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--bin", default="target/release/nmm")
    a = ap.parse_args()
    rng = random.Random(a.seed)
    bin_ = os.path.abspath(a.bin)
    out = {"experiment": "crash", "seed": a.seed, "A_serve_sigkill": scenario_a(bin_, rng, a.rounds), "B_put_sigkill": scenario_b(bin_, rng, a.rounds)}
    print(json.dumps(out, indent=2))
    ok = out["A_serve_sigkill"]["final_lost_acked"] == 0 and all(r["lost_acked"] == 0 and r["verify_errors"] == 0 for r in out["A_serve_sigkill"]["rounds"]) \
        and out["B_put_sigkill"]["all_atomic"] and out["B_put_sigkill"]["all_verified"]
    sys.exit(0 if ok else 1)

if __name__ == "__main__":
    main()
