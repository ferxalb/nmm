#!/usr/bin/env python3
"""Phase 1.4 gate B3: byte-budget sweep on real corpora.

Budgets 64/128/256/512 MiB x working sets 2x/4x/8x the budget x access patterns uniform, zipf,
bursty, adversarial and roundrobin ("sequential").

The working set is measured in *charged* bytes. A partition's charge after open is
PARTITION_FIXED_BYTES (256 KiB) + its checkpoint size + its heap (no replay tail on this store).
The eight real namespaces of the scale store add up to about 349 MiB, which is too little for the
larger cells. The sweep store therefore holds **replicas**: hard-linked copies of the real
partition directories under new namespace names (`<ns>__r<i>`). Each replica is opened, charged
and cached independently. They share the page cache and disk blocks, though, so they are not
independent I/O. Queries for a replica come from the original corpus with a different seed. The
server runs read-only (no writer) with max_open 128, so the byte budget is the binding limit.

Cell construction (preregistered rule: infeasible cells are reported, not hidden):
- Namespaces whose charge exceeds the budget can never be admitted and are excluded from that
  budget's working sets. They are listed as `inadmissible`.
- The working set is the smallest prefix of the cycle (admissible namespaces in ascending
  charge, replica 0, then replica 1, ...) whose total charge is at least k x budget. If more
  replicas are needed than exist, the cell is infeasible.

Usage: sweep.py --bin CAND --base-store SCALE_STORE --sweep-store NEW_DIR --out OUTDIR [--replicas 12]
"""
import argparse, json, os, shutil, subprocess, sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
CORPORA = {"source": "bench-data/source", "trajs": "bench-data/trajectories", "swesmith": "bench-data/swesmith_trajs",
           "trajs_extra": "bench-data/trajs_extra", "nebius5_11": "bench-data/scale/nebius5_11",
           "swesmith1_7": "bench-data/scale/swesmith1_7", "swezero": "bench-data/scale/swezero",
           "swezero4_9": "bench-data/scale/swezero4_9"}
FIXED = 256 << 10
MIB = 1 << 20


def charge(nsdir):
    ck = [f for f in os.listdir(nsdir) if f.startswith("frags.") and f.endswith(".ckpt")]
    return FIXED + sum(os.path.getsize(os.path.join(nsdir, f)) for f in ck)


def build_store(base, dst, replicas):
    if os.path.exists(dst):
        return
    subprocess.run(["cp", "-al", base, dst], check=True)
    for f in ("LOCK", "NMM-CONFIG.json", "index/WRITER.lock"):
        p = os.path.join(dst, f)
        if os.path.exists(p):
            data = open(p, "rb").read(); os.unlink(p); open(p, "wb").write(data)
    nsroot = os.path.join(dst, "index", "ns")
    for ns in CORPORA:
        for r in range(1, replicas):
            subprocess.run(["cp", "-al", os.path.join(nsroot, ns), os.path.join(nsroot, f"{ns}__r{r}")], check=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True); ap.add_argument("--base-store", required=True)
    ap.add_argument("--sweep-store", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--replicas", type=int, default=12); ap.add_argument("--queries", type=int, default=1000)
    ap.add_argument("--clients", type=int, default=4); ap.add_argument("--cgroup-parent", default="")
    ap.add_argument("--budgets", default="64,128,256,512"); ap.add_argument("--ks", default="2,4,8")
    ap.add_argument("--patterns", default="uniform,zipf,bursty,adversarial,roundrobin")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    build_store(a.base_store, a.sweep_store, a.replicas)
    nsroot = os.path.join(a.sweep_store, "index", "ns")
    ch = {ns: charge(os.path.join(nsroot, ns)) for ns in CORPORA}
    cells = []
    for B in [int(x) for x in a.budgets.split(",")]:
        bb = B * MIB
        adm = sorted([ns for ns in CORPORA if ch[ns] <= bb], key=lambda n: ch[n])
        inadm = [ns for ns in CORPORA if ch[ns] > bb]
        for k in [int(x) for x in a.ks.split(",")]:
            need, ws, tot = k * bb, [], 0
            for r in range(a.replicas):
                for ns in adm:
                    if tot >= need:
                        break
                    ws.append(ns if r == 0 else f"{ns}__r{r}"); tot += ch[ns]
            feasible = tot >= need
            cell = {"budget_mib": B, "k": k, "ws_bytes": tot, "ws_namespaces": len(ws), "inadmissible": inadm, "feasible": feasible}
            if not feasible:
                cell["reason"] = f"needs {need / MIB:.0f} MiB of admissible partitions; {a.replicas} replicas give {tot / MIB:.0f} MiB"
                cells.append(cell); print(json.dumps(cell), flush=True); continue
            for pat in a.patterns.split(","):
                order = sorted(ws, key=lambda n: -ch[n.split("__")[0]]) if pat == "adversarial" else ws
                corp = []
                for n in order:
                    corp += ["--corpus", f"{n}={CORPORA[n.split('__')[0]]}"]
                out = os.path.join(a.out, f"b{B}-k{k}-{pat}.json")
                cmd = [sys.executable, "-I", os.path.join(ROOT, "bench/p14/churn.py"), "--bin", a.bin, "--store", a.sweep_store,
                       "--cache", "128", "--cache-bytes", str(bb), "--pattern", pat, "--queries", str(a.queries),
                       "--per-ns", "40", "--clients", str(a.clients), "--read-only", "--ns-subset", ",".join(order),
                       "--sample-every", "50", "--out", out] + corp
                if a.cgroup_parent:
                    cmd += ["--cgroup-parent", a.cgroup_parent]
                p = subprocess.run(cmd, capture_output=True, text=True, cwd=ROOT)
                if p.returncode != 0:
                    c = dict(cell, pattern=pat, error=p.stderr[-2000:]); cells.append(c); print(json.dumps(c), flush=True); continue
                r = json.load(open(out)); ch_ = r["churn"]; lat = ch_["latency"] or {}
                fin = ch_["final_cache_stats"]
                c = dict(cell, pattern=pat, p50_ms=lat.get("p50_ms"), p95_ms=lat.get("p95_ms"), p99_ms=lat.get("p99_ms"),
                         ok=ch_["status"].get("200", 0), rejected_503=ch_["status"].get("503", 0),
                         budget_peak_bytes=fin["cache_budget"]["peak"], budget_limit=fin["cache_budget"]["limit"],
                         budget_rejected=fin["cache_budget"]["rejected"], over_limit_samples=ch_["budget_over_limit_samples"],
                         samples=len(ch_["budget_samples"]), evictions=fin["evictions"], opens=fin["opens"], revived=fin["revived"],
                         vm_hwm_mib=(ch_["vm_hwm_kib"] or 0) / 1024, cgroup_max_mib=((ch_["cgroup"] or {}).get("max_usage_bytes", 0)) / MIB)
                cells.append(c); print(json.dumps(c), flush=True)
    json.dump({"bin": a.bin, "charges": ch, "replicas": a.replicas, "queries": a.queries, "clients": a.clients, "cells": cells},
              open(os.path.join(a.out, "sweep.json"), "w"), indent=1)


main()
