#!/usr/bin/env python3
"""Phase 1 closure: SIGKILL, interrupted-recovery and compound-fault campaign.

Derived from bench/p15/sigkill_points.py; the write pattern and the checks are the same:
- concurrent clients PUT documents with a unique token, one in-flight PUT per key, and every
  PUT answered 200 is recorded as acknowledged; a PUT without an answer stays "pending" (an
  ambiguous outcome: it may or may not be durable);
- after the scenario, a clean server must return every acknowledged document byte-exact (or a
  later pending PUT of the same key), deep `nmm verify` must be clean before and after
  `nmm gc --grace-secs 0`, the index must catch up, and a token search must find a sample of
  acknowledged documents.

A scenario has up to two faulted phases before the clean check, each under the same write load:
  phase 1: the server runs with NMM_FAULT=<spec1> until it dies or 60 s pass;
  phase 2 (optional, "interrupted recovery"): the server restarts on the crashed store with
           NMM_FAULT=<spec2>, so the kill lands while it recovers (store open, index catch-up
           and checkpointing, the first maintenance run) or shortly after.
Compound scenarios inject EIO/ENOSPC first and kill later in the same phase.

The whole campaign runs on one store, so damage would accumulate. Each server runs with
`--serve-args` (default: maintenance every second, GC grace 6 s) and the extra environment
given by --env (for example NMM_INDEX_CKPT_TAIL=4096,65536 to reach index.ckpt.* at hit 40).

Usage: sigkill_closure.py --bin BIN --out OUT.json [--set unreached|recovery|compound|all]
"""
import argparse, hashlib, json, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import urllib.request, urllib.error, urllib.parse

# The four Phase 1.6 pairs that were never reached (bench-results/p1.6/accept/crash/sigkill.json).
UNREACHED = [(f"index.ckpt.{p}@40=kill", None) for p in ("create", "before_sync", "before_rename", "after_rename")]
# Kill during the recovery run, after a first kill at a commit or index boundary.
RECOVERY = [
    ("store.commit.after_manifest@5=kill", "index.update.after_log_sync@1=kill"),
    ("store.commit.after_manifest@5=kill", "index.update.before_log_sync@1=kill"),
    ("backend.create_if_absent.after_link@4=kill", "index.update.after_commit@1=kill"),
    ("index.update.after_log_sync@3=kill", "index.update.after_log_sync@1=kill"),
    ("index.update.after_log_sync@3=kill", "index.ckpt.before_rename@1=kill"),
    ("index.ckpt.before_rename@2=kill", "index.ckpt.after_rename@1=kill"),
    ("store.merge.before_manifest@2=kill", "store.merge.before_upload@1=kill"),
    ("store.merge.before_upload@2=kill", "store.gc.delete_segment@1=kill"),
    ("store.gc.delete_manifest@2=kill", "store.gc.delete_manifest@1=kill"),
    ("store.commit.before_manifest@8=kill", "store.commit.before_manifest@1=kill"),
    ("backend.put_file.after_rename@6=kill", "backend.create_if_absent.sync_dir@1=kill"),
    ("index.update.after_commit@3=kill", "store.commit.after_manifest@1=kill"),
]
# EIO/ENOSPC, then a kill in the same phase; and faults during recovery.
COMPOUND = [
    ("backend.create_if_absent.sync_dir@3=eio,store.commit.after_manifest@6=kill", None),
    ("backend.put_file.before_rename@3=err,store.commit.before_manifest@6=kill", None),
    ("store.txn.stage_chunk@20=eio,store.txn.stage_chunk@21=err,backend.create_if_absent.after_link@8=kill", None),
    ("index.update.after_log_sync@2=eio,index.update.after_commit@4=kill", None),
    ("index.ckpt.before_sync@1=err,index.ckpt.after_rename@3=kill", None),
    ("store.merge.before_manifest@1=eio,store.merge.before_manifest@3=kill", None),
    ("store.gc.delete_segment@1=eio,store.gc.delete_manifest@2=kill", None),
    ("store.commit.after_manifest@4=kill", "backend.create_if_absent.sync_dir@2=eio,index.update.after_log_sync@2=kill"),
    ("index.update.before_log_sync@2=kill", "index.update.after_log_sync@1=err,index.ckpt.create@1=kill"),
]


def http(method, url, data=None, timeout=30):
    req = urllib.request.Request(url, data=data, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.status, r.read()


def doc(rng, token):
    words = "agent memory tool call result context budget segment manifest commit".split()
    lines = [" ".join(rng.choice(words) for _ in range(12)) for _ in range(rng.randrange(20, 400))]
    lines.insert(rng.randrange(len(lines)), f"unique {token} marker")
    return ("\n".join(lines) + "\n").encode()


class Campaign:
    def __init__(self, a):
        self.a = a
        self.rng = random.Random(a.seed)
        self.store = tempfile.mkdtemp(prefix="nmm-closure-kill-")
        shutil.rmtree(self.store)
        subprocess.run([a.bin, "--store", self.store, "init"], check=True, capture_output=True)
        self.acked, self.pending, self.key_locks = {}, {}, {}
        self.port = 19300 + self.rng.randrange(500)
        self.tok = [0]
        self.env = dict(os.environ)
        self.env.pop("NMM_FAULT", None)
        for kv in a.env:
            k, v = kv.split("=", 1)
            self.env[k] = v

    def spawn(self, fault):
        env = dict(self.env)
        if fault:
            env["NMM_FAULT"] = fault
        return subprocess.Popen([self.a.bin, "--store", self.store, "serve", "--listen", f"127.0.0.1:{self.port}", "--threads", "8", *self.a.serve_args.split()],
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)

    def wait_ready(self, p, limit=30):
        t0 = time.time()
        while time.time() - t0 < limit:
            if p.poll() is not None:
                return False
            try:
                if http("GET", f"http://127.0.0.1:{self.port}/healthz", timeout=1)[0] == 200:
                    return True
            except Exception:
                time.sleep(0.05)
        raise RuntimeError("server not ready")

    def phase(self, fault, window):
        """Run a server with `fault` under write load until it dies or `window` s pass."""
        p = self.spawn(fault)
        ready = self.wait_ready(p)
        stop = threading.Event(); lock = threading.Lock(); sent = [0]

        def writer():
            wr = random.Random(self.rng.random())
            while not stop.is_set():
                with lock:
                    self.tok[0] += 1; t = f"tok{self.tok[0]:07d}x"
                ns = f"ns{wr.randrange(3)}"; key = f"k{wr.randrange(200)}"
                body = doc(wr, t); h = hashlib.sha256(body).hexdigest()
                with lock:
                    kl = self.key_locks.setdefault((ns, key), threading.Lock())
                if not kl.acquire(blocking=False):
                    continue
                try:
                    with lock:
                        self.pending.setdefault((ns, key), {})[h] = t
                    st, _ = http("PUT", f"http://127.0.0.1:{self.port}/v1/objects/{ns}/{key}", body, timeout=20)
                    if st == 200:
                        with lock:
                            self.acked[(ns, key)] = (h, t); self.pending[(ns, key)] = {}; sent[0] += 1
                except urllib.error.HTTPError as e:
                    # An explicit failure: the outcome header says whether it may be durable.
                    if e.headers.get("X-NMM-Outcome") in ("rejected", "aborted"):
                        with lock:
                            self.pending.get((ns, key), {}).pop(h, None)
                except Exception:
                    pass
                finally:
                    kl.release()
        ths = []
        if ready:
            ths = [threading.Thread(target=writer) for _ in range(4)]
            for t in ths:
                t.start()
        t0 = time.time()
        while p.poll() is None and time.time() - t0 < window:
            time.sleep(0.05)
        killed = p.poll() is not None and p.returncode == -signal.SIGKILL
        if p.poll() is None:
            p.send_signal(signal.SIGTERM); p.wait(timeout=120)
        stop.set()
        for t in ths:
            t.join()
        return {"fault": fault, "ready": ready, "killed": killed, "acked": sent[0], "secs": round(time.time() - t0, 2)}

    def check(self):
        p2 = self.spawn(None)
        assert self.wait_ready(p2), "clean server did not start: " + p2.stderr.read().decode()[-400:]
        base = f"http://127.0.0.1:{self.port}"
        lost = 0; ambiguous = 0
        for (ns, key), (h, t) in list(self.acked.items()):
            try:
                _, body = http("GET", f"{base}/v1/objects/{ns}/{key}")
                got = hashlib.sha256(body).hexdigest()
                if got != h:
                    if got in self.pending.get((ns, key), {}):
                        ambiguous += 1; self.acked[(ns, key)] = (got, self.pending[(ns, key)][got])
                    else:
                        lost += 1
            except urllib.error.HTTPError:
                lost += 1
            self.pending[(ns, key)] = {}
        for (ns, key), pend in list(self.pending.items()):
            if (ns, key) in self.acked or not pend:
                continue
            try:
                _, body = http("GET", f"{base}/v1/objects/{ns}/{key}")
                got = hashlib.sha256(body).hexdigest()
                if got in pend:
                    ambiguous += 1; self.acked[(ns, key)] = (got, pend[got])
            except urllib.error.HTTPError:
                pass
            self.pending[(ns, key)] = {}
        t0 = time.time(); caught = False
        while time.time() - t0 < 90:
            s = json.loads(http("GET", f"{base}/v1/stats")[1])
            if s["index"]["seq"] >= s["store"]["manifest_seq"]:
                caught = True; break
            time.sleep(0.2)
        sample = self.rng.sample(sorted(self.acked.items()), min(25, len(self.acked)))
        missing = 0
        for (ns, key), (_, t) in sample:
            q = urllib.parse.urlencode({"ns": ns, "q": t, "k": 5, "refs_only": "1"})
            hits = json.loads(http("GET", f"{base}/v1/search?{q}")[1])["hits"]
            if not any(h["key"] == key for h in hits):
                missing += 1
        p2.send_signal(signal.SIGTERM); p2.wait(timeout=120)
        v = subprocess.run([self.a.bin, "--store", self.store, "verify", "--json"], capture_output=True, text=True)
        try:
            verr = len(json.loads(v.stdout).get("errors", []))
        except ValueError:
            verr = -1
        subprocess.run([self.a.bin, "--store", self.store, "gc", "--grace-secs", "0", "--keep-manifests", "4"], check=True, capture_output=True)
        v2 = subprocess.run([self.a.bin, "--store", self.store, "verify", "--json"], capture_output=True, text=True)
        try:
            v2err = len(json.loads(v2.stdout).get("errors", []))
        except ValueError:
            v2err = -1
        return {"acked_total": len(self.acked), "lost_acked": lost, "ambiguous_durable": ambiguous, "verify_errors": verr,
                "post_gc_verify_errors": v2err, "index_caught_up": caught, "search_sample": len(sample), "search_missing": missing}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--set", default="all", help="unreached, recovery, compound or all")
    ap.add_argument("--seed", type=int, default=1207)
    ap.add_argument("--env", action="append", default=[], help="KEY=VALUE for every server")
    ap.add_argument("--serve-args", default="--maintenance-secs 1 --checkpoint-every 20 --keep-manifests 4 --gc-grace-secs 6")
    a = ap.parse_args()
    sets = {"unreached": UNREACHED, "recovery": RECOVERY, "compound": COMPOUND}
    names = list(sets) if a.set == "all" else a.set.split(",")
    c = Campaign(a)
    runs = []
    for name in names:
        for spec1, spec2 in sets[name]:
            ph = [c.phase(spec1, 60)]
            if spec2:
                ph.append(c.phase(spec2, 30))
            r = {"set": name, "phases": ph, **c.check()}
            r["ok"] = (r["lost_acked"] == 0 and r["verify_errors"] == 0 and r["post_gc_verify_errors"] == 0
                       and r["index_caught_up"] and r["search_missing"] == 0)
            runs.append(r); print(json.dumps(r), flush=True)
    ok = all(r["ok"] for r in runs)
    kills = sum(p["killed"] for r in runs for p in r["phases"] if "kill" in p["fault"])
    want = sum(1 for r in runs for p in r["phases"] if "kill" in p["fault"])
    out = {"binary_sha256": hashlib.sha256(open(a.bin, "rb").read()).hexdigest(), "seed": a.seed, "env": a.env, "serve_args": a.serve_args,
           "runs": runs, "kills_reached": kills, "kill_phases": want, "all_invariants_hold": ok}
    json.dump(out, open(a.out, "w"), indent=1)
    print("ALL_OK" if ok else "VIOLATION", f"{kills} of {want} kill phases reached")
    shutil.rmtree(c.store, ignore_errors=True)
    sys.exit(0 if ok else 1)


main()
