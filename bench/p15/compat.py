#!/usr/bin/env python3
"""Phase 1.5 (C-COMPAT): cross-version compatibility of the persistent format.

Two directions, each on a fresh store:

- downgrade: the candidate writes (many small commits, deletes, a snapshot, overwrites), merges
  segments, writes a checkpoint and runs GC. Then the *baseline* binary must open it: deep
  verify without errors, the same listing (all versions), byte-identical content for every
  version, the snapshot view, and an index build and search that finds sampled tokens.
- upgrade: the baseline writes, then the candidate verifies, merges and writes more; then the
  baseline reads again.

Usage: compat.py BASE_BIN CAND_BIN OUT.json
"""
import hashlib, json, os, random, shutil, subprocess, sys, tempfile


def run(b, store, *args, data=None, check=True):
    r = subprocess.run([b, "--store", store, *args], input=data, capture_output=True)
    if check and r.returncode != 0:
        raise SystemExit(f"{b} {' '.join(args)} failed: {r.stderr.decode()[-600:]}")
    return r


def put_files(b, store, ns, files, tmp):
    d = tempfile.mkdtemp(dir=tmp)
    for k, v in files.items():
        p = os.path.join(d, k)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, "wb").write(v)
    run(b, store, "put", "--no-index", ns, d + "/")
    shutil.rmtree(d)


def listing(b, store, ns, *extra):
    out = run(b, store, "ls", ns, "--json", *extra).stdout.decode()
    return [json.loads(l) for l in out.splitlines() if l.strip()]


def content(b, store, ns, key, version=None, snapshot=None):
    args = ["get", ns, key]
    if version is not None:
        args += ["--version", str(version)]
    if snapshot:
        args += ["--snapshot", snapshot]
    return hashlib.sha256(run(b, store, *args).stdout).hexdigest()


def write_phase(b, store, rng, tmp, tokens, rounds):
    for r in range(rounds):
        files = {}
        for _ in range(rng.randrange(1, 6)):
            k = f"d{rng.randrange(8)}/k{rng.randrange(60)}.txt"
            t = f"tok{len(tokens):06d}z"
            tokens[t] = k
            files[k] = (f"round {r} unique {t} " + " ".join(rng.choice(["alpha", "beta", "gamma", "delta"]) for _ in range(rng.randrange(5, 400)))).encode()
        put_files(b, store, "ns", files, tmp)
        if rng.random() < 0.1:
            items = listing(b, store, "ns")
            if items:
                run(b, store, "rm", "ns", rng.choice(items)["key"], check=False)


def check(base, cand, store, reader, tokens, snapshot):
    rep = {}
    v = json.loads(run(reader, store, "verify", "--json", check=False).stdout)
    rep["verify_errors"] = len(v.get("errors", []))
    lb, lc = listing(base, store, "ns", "--versions"), listing(cand, store, "ns", "--versions")
    rep["listing_identical"] = lb == lc
    items = [o for o in lc if not o["deleted"]]
    diff = 0
    for o in items:
        ver = o.get("version")
        if content(base, store, "ns", o["key"], ver) != content(cand, store, "ns", o["key"], ver):
            diff += 1
    rep["versions_compared"] = len(items)
    rep["content_differences"] = diff
    sb, sc = listing(base, store, "ns", "--snapshot", snapshot), listing(cand, store, "ns", "--snapshot", snapshot)
    rep["snapshot_listing_identical"] = sb == sc and len(sb) > 0
    run(reader, store, "index")
    latest = {o["key"]: run(cand, store, "get", "ns", o["key"]).stdout for o in listing(cand, store, "ns")}
    live = sorted(t for t, k in tokens.items() if t.encode() in latest.get(k, b""))
    sample = random.Random(5).sample(live, min(20, len(live)))
    found = 0
    for t in sample:
        out = run(reader, store, "search", "ns", t, "--json", check=False).stdout
        try:
            hits = json.loads(out).get("hits", [])
        except ValueError:
            hits = []
        found += any(h.get("key") == tokens[t] for h in hits)
    rep["search_sampled"] = len(sample)
    rep["search_found"] = found
    return rep


def main():
    base, cand, out = sys.argv[1:4]
    tmp = tempfile.mkdtemp(prefix="nmm-compat-")
    res = {"base": hashlib.sha256(open(base, "rb").read()).hexdigest(), "cand": hashlib.sha256(open(cand, "rb").read()).hexdigest()}
    rng = random.Random(15)

    # downgrade: candidate writes and merges, baseline reads
    st = os.path.join(tmp, "down")
    run(cand, st, "init")
    tokens = {}
    write_phase(cand, st, rng, tmp, tokens, 60)
    run(cand, st, "snapshot", "s1")
    write_phase(cand, st, rng, tmp, tokens, 40)
    m = json.loads(run(cand, st, "merge", "--small-bytes", str(1 << 20), "--fanout", "4").stdout)
    run(cand, st, "checkpoint")
    run(cand, st, "gc", "--grace-secs", "0", "--keep-manifests", "2")
    res["downgrade_merge"] = m
    res["downgrade"] = check(base, cand, st, base, tokens, "s1")

    # upgrade: baseline writes, candidate merges and writes more, baseline reads again
    st2 = os.path.join(tmp, "up")
    run(base, st2, "init")
    tokens2 = {}
    write_phase(base, st2, rng, tmp, tokens2, 50)
    run(base, st2, "snapshot", "s1")
    res["upgrade_cand_reads"] = check(base, cand, st2, cand, tokens2, "s1")
    res["upgrade_merge"] = json.loads(run(cand, st2, "merge", "--small-bytes", str(1 << 20), "--fanout", "4").stdout)
    write_phase(cand, st2, rng, tmp, tokens2, 20)
    run(cand, st2, "gc", "--grace-secs", "0", "--keep-manifests", "2")
    res["upgrade_then_base_reads"] = check(base, cand, st2, base, tokens2, "s1")

    def ok(r):
        return r["verify_errors"] == 0 and r["listing_identical"] and r["content_differences"] == 0 and r["snapshot_listing_identical"] and r["search_found"] == r["search_sampled"]

    res["merges_happened"] = res["downgrade_merge"]["groups"] > 0 and res["upgrade_merge"]["groups"] > 0
    res["pass"] = all(ok(res[k]) for k in ("downgrade", "upgrade_cand_reads", "upgrade_then_base_reads")) and res["merges_happened"]
    json.dump(res, open(out, "w"), indent=1)
    print(json.dumps(res))
    shutil.rmtree(tmp, ignore_errors=True)
    sys.exit(0 if res["pass"] else 1)


main()
