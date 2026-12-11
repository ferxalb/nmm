#!/usr/bin/env python3
"""Phase 1.5 (gate V3): real-process SIGKILL at instrumented commit boundaries.

Phase 1.5 copy of bench/p14/sigkill_points.py. Changes: the Phase 1.5 points
(`backend.create_if_absent.sync_dir`, `store.merge.before_upload`, `store.merge.before_manifest`,
`store.gc.delete_segment`, `store.gc.delete_manifest`) and `--serve-args` (default: maintenance
every second and a 6 s GC grace, so merges, checkpoints and GC deletions of both manifests and
segments run concurrently with the writers and their points are reached; the server shortens
its writer lease to 2 s to match).


For each fault point P and hit count N, the harness runs these steps:
1. Start `nmm serve` with NMM_FAULT=P@N=kill. The server's own fault point SIGKILLs the process
   when the N-th hit of P is reached. Store points are on the PUT commit path. Index points are
   on the background indexer's update and checkpoint path.
2. Concurrent clients PUT documents. Each contains a unique token, and each one acknowledged
   with HTTP 200 is recorded. The run continues until the process dies, or a timeout (no
   crash = point not reached, reported as such).
3. Restart without faults, then check:
   - every acknowledged PUT is readable byte-exact (no acknowledged write lost);
   - `nmm verify` (deep) reports no errors;
   - the index catches up, and a search for the unique token of a sample of acknowledged
     documents finds that document (index consistent after the crash).

Every check runs on the same store, across all points and runs, so damage accumulates if any
crash leaves it.
Usage: sigkill_points.py --bin target/release/nmm --out OUT.json [--runs 2]
"""
import argparse, hashlib, json, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import urllib.request, urllib.error, urllib.parse

POINTS = [
    "store.commit.before_manifest", "backend.create_if_absent.before_sync", "backend.create_if_absent.before_link",
    "backend.create_if_absent.after_link", "store.commit.after_manifest", "backend.put_file.before_rename",
    "backend.put_file.after_rename", "backend.create_if_absent.sync_dir",
    "store.merge.before_upload", "store.merge.before_manifest", "store.gc.delete_segment", "store.gc.delete_manifest",
    "index.update.before_log_sync", "index.update.after_log_sync", "index.update.after_commit",
    "index.ckpt.create", "index.ckpt.before_sync", "index.ckpt.before_rename", "index.ckpt.after_rename",
]

def http(method, url, data=None, timeout=30):
    req = urllib.request.Request(url, data=data, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.status, r.read()

SERVE_ARGS = []

def start(bin_, store, port, fault=None):
    env = dict(os.environ)
    env.pop("NMM_FAULT", None)
    if fault:
        env["NMM_FAULT"] = fault
    p = subprocess.Popen([bin_, "--store", store, "serve", "--listen", f"127.0.0.1:{port}", "--threads", "8", *SERVE_ARGS],
                         stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
    t0 = time.time()
    while time.time() - t0 < 30:
        if p.poll() is not None:
            raise RuntimeError("server exited before ready: " + p.stderr.read().decode()[-400:])
        try:
            if http("GET", f"http://127.0.0.1:{port}/healthz", timeout=1)[0] == 200:
                return p
        except Exception:
            time.sleep(0.05)
    raise RuntimeError("server not ready")

def doc(rng, token):
    words = "agent memory tool call result context budget segment manifest commit".split()
    lines = [" ".join(rng.choice(words) for _ in range(12)) for _ in range(rng.randrange(20, 400))]
    lines.insert(rng.randrange(len(lines)), f"unique {token} marker")
    return ("\n".join(lines) + "\n").encode()

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--points", default="", help="comma-separated subset of POINTS (default: all)")
    ap.add_argument("--fresh-store-per-point", action="store_true",
                    help="start every point from an empty store (checkpoint cadence slows as the log grows)")
    ap.add_argument("--hits", default="1,3,40", help="comma-separated hit counts at which to kill"); ap.add_argument("--seed", type=int, default=14)
    ap.add_argument("--serve-args", default="--maintenance-secs 1 --checkpoint-every 20 --keep-manifests 4 --gc-grace-secs 6")
    a = ap.parse_args()
    SERVE_ARGS.extend(a.serve_args.split())
    rng = random.Random(a.seed)
    store = tempfile.mkdtemp(prefix="nmm-sigkill-"); shutil.rmtree(store)
    subprocess.run([a.bin, "--store", store, "init"], check=True, capture_output=True)
    acked = {}  # (ns, key) -> (sha256, token) of the last acknowledged PUT
    # PUTs sent after the key's last acknowledgement whose response never arrived (the process was
    # killed). Any of them may be durable: a kill after manifest publication is an ambiguous
    # outcome, not a lost write (FAILURE_MODEL.md section 2).
    pending = {}  # (ns, key) -> {sha256: token}
    key_locks = {}
    port = 18800 + rng.randrange(500)
    results = []
    tok = [0]
    points = a.points.split(",") if a.points else POINTS
    for point in points:
        assert point in POINTS, point
        if a.fresh_store_per_point and results:
            shutil.rmtree(store, ignore_errors=True)
            subprocess.run([a.bin, "--store", store, "init"], check=True, capture_output=True)
            acked.clear(); pending.clear(); key_locks.clear()
        for n in [int(x) for x in a.hits.split(",")]:
            proc = start(a.bin, store, port, f"{point}@{n}=kill")
            stop = threading.Event(); lock = threading.Lock(); sent = [0]
            def writer(tid):
                wr = random.Random(rng.random())
                while not stop.is_set():
                    with lock:
                        tok[0] += 1; t = f"tok{tok[0]:07d}x"
                    ns = f"ns{wr.randrange(3)}"; key = f"k{wr.randrange(200)}"
                    body = doc(wr, t); h = hashlib.sha256(body).hexdigest()
                    with lock:
                        kl = key_locks.setdefault((ns, key), threading.Lock())
                    if not kl.acquire(blocking=False):
                        continue  # one in-flight PUT per key, so acknowledgement order is commit order
                    try:
                        with lock:
                            pending.setdefault((ns, key), {})[h] = t
                        st, _ = http("PUT", f"http://127.0.0.1:{port}/v1/objects/{ns}/{key}", body, timeout=20)
                        if st == 200:
                            with lock:
                                acked[(ns, key)] = (h, t); pending[(ns, key)] = {}; sent[0] += 1
                    except Exception:
                        pass  # connection refused/reset after the kill: not acknowledged, stays pending
                    finally:
                        kl.release()
            ths = [threading.Thread(target=writer, args=(i,)) for i in range(4)]
            for t in ths: t.start()
            t0 = time.time()
            while proc.poll() is None and time.time() - t0 < 60:
                time.sleep(0.05)
            killed = proc.poll() is not None and proc.returncode == -signal.SIGKILL
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM); proc.wait(timeout=60)
            stop.set()
            for t in ths: t.join()
            # restart clean and check
            p2 = start(a.bin, store, port)
            lost = 0; ambiguous_durable = 0
            for (ns, key), (h, t) in list(acked.items()):
                try:
                    _, body = http("GET", f"http://127.0.0.1:{port}/v1/objects/{ns}/{key}")
                    got = hashlib.sha256(body).hexdigest()
                    if got == h:
                        pass
                    elif got in pending.get((ns, key), {}):
                        # a later unacknowledged PUT became durable: adopt it as the key's state
                        ambiguous_durable += 1
                        acked[(ns, key)] = (got, pending[(ns, key)][got])
                    else:
                        lost += 1
                except urllib.error.HTTPError:
                    lost += 1
                pending[(ns, key)] = {}
            for (ns, key), pend in list(pending.items()):
                if (ns, key) in acked or not pend:
                    continue
                try:  # never acknowledged at all, but durable: adopt
                    _, body = http("GET", f"http://127.0.0.1:{port}/v1/objects/{ns}/{key}")
                    got = hashlib.sha256(body).hexdigest()
                    if got in pend:
                        ambiguous_durable += 1; acked[(ns, key)] = (got, pend[got])
                except urllib.error.HTTPError:
                    pass
                pending[(ns, key)] = {}
            # index catches up, then a sample of acknowledged tokens must be found
            t0 = time.time(); caught = False
            while time.time() - t0 < 60:
                s = json.loads(http("GET", f"http://127.0.0.1:{port}/v1/stats")[1])
                if s["index"]["seq"] >= s["store"]["manifest_seq"]:
                    caught = True; break
                time.sleep(0.2)
            sample = rng.sample(sorted(acked.items()), min(25, len(acked)))
            missing = 0
            for (ns, key), (_, t) in sample:
                q = urllib.parse.urlencode({"ns": ns, "q": t, "k": 5, "refs_only": "1"})
                hits = json.loads(http("GET", f"http://127.0.0.1:{port}/v1/search?{q}")[1])["hits"]
                if not any(h["key"] == key for h in hits): missing += 1
            p2.send_signal(signal.SIGTERM); p2.wait(timeout=120)
            v = subprocess.run([a.bin, "--store", store, "verify", "--json"], capture_output=True, text=True)
            rep = json.loads(v.stdout)
            # Bound disk use (one full manifest per commit) and check GC on post-crash state: the
            # server is stopped, so a zero grace period cannot race a writer.
            subprocess.run([a.bin, "--store", store, "gc", "--grace-secs", "0", "--keep-manifests", "4"], check=True, capture_output=True)
            v2 = subprocess.run([a.bin, "--store", store, "verify", "--json"], capture_output=True, text=True)
            gc_errors = len(json.loads(v2.stdout).get("errors", []))
            r = {"point": point, "hit": n, "killed_at_point": killed, "acked_total": len(acked), "acked_this_run": sent[0],
                 "lost_acked": lost, "ambiguous_durable": ambiguous_durable, "verify_errors": len(rep.get("errors", [])), "post_gc_verify_errors": gc_errors, "index_caught_up": caught,
                 "search_sample": len(sample), "search_missing": missing}
            results.append(r); print(json.dumps(r), flush=True)
    ok = all(r["lost_acked"] == 0 and r["verify_errors"] == 0 and r.get("post_gc_verify_errors", 0) == 0 and r["index_caught_up"] and r["search_missing"] == 0 for r in results)
    out = {"binary_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "hits": a.hits, "seed": a.seed, "fresh_store_per_point": a.fresh_store_per_point,
           "kill_window_s": 60, "writers": 4, "serve_args": a.serve_args, "runs": results,
           "points_reached": sum(r["killed_at_point"] for r in results), "all_invariants_hold": ok}
    json.dump(out, open(a.out, "w"), indent=1)
    print("ALL_OK" if ok else "VIOLATION", out["points_reached"], "kills of", len(results))
    shutil.rmtree(store, ignore_errors=True)
    sys.exit(0 if ok else 1)

main()
