#!/usr/bin/env bash
# Phase 1.5 R9-3 (plan amendment M1): physical write amplification in the P1-C write mix.
# For each rep, in ABBA order, a fresh copy of the same scale store is served by the baseline
# or the candidate binary with its default flags, and driven open-loop at a fixed rate with the
# P1-C mix (refs-only searches plus 2 % PUTs, bench/p14/openloop.py, fixed seed per rep). The
# server's /proc/<pid>/io write_bytes over the run is divided by the PUTs acknowledged with 200.
# Usage: r9_mix.sh BASE_BIN CAND_BIN SRC_STORE WORKDIR OUT.jsonl [REPS] [DURATION_S] [RATE]
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE=$1; CAND=$2; SRC=$3; W=$4; OUT=$5; REPS=${6:-5}; DUR=${7:-300}; RATE=${8:-600}
mkdir -p "$W"
Q="$W/queries.txt"
python3 -I - "$Q" <<'PY'
import sys
sys.path.insert(0, "bench/p12")
from http_search import gen_queries
out = []
for j, d in enumerate(["bench-data/source", "bench-data/trajectories", "bench-data/scale/swezero"]):
    out += [x["q"].replace("\n", " ") for x in gen_queries(d, 300, 7000 + j)]
open(sys.argv[1], "w").write("\n".join(q for q in out if q.strip()) + "\n")
PY
PORT=7831
for ((i = 0; i < REPS; i++)); do
    if ((i % 2 == 0)); then order="base cand"; else order="cand base"; fi
    for which in $order; do
        if [ "$which" = base ]; then BIN=$BASE; else BIN=$CAND; fi
        ST="$W/store"
        rm -rf "$ST"
        cp -a "$SRC" "$ST"
        sync
        "$BIN" serve --store "$ST" --listen 127.0.0.1:$PORT --threads 8 > "$W/server-$which-$i.log" 2>&1 &
        SRV=$!
        until curl -sf http://127.0.0.1:$PORT/healthz > /dev/null; do sleep 0.2; done
        io0=$(awk '/^write_bytes/{print $2}' /proc/$SRV/io)
        python3 -I bench/p14/openloop.py --port $PORT --mode open --rate "$RATE" --concurrency 32 --duration "$DUR" \
            --queries "$Q" --ns source,trajs,swezero --put-frac 0.02 --seed $((500 + i)) --out "$W/ol-$which-$i.json" > /dev/null
        io1=$(awk '/^write_bytes/{print $2}' /proc/$SRV/io)
        curl -sf http://127.0.0.1:$PORT/metrics > "$W/metrics-$which-$i.txt" || true
        kill -TERM $SRV; wait $SRV || true
        python3 -I - "$W/ol-$which-$i.json" "$W/metrics-$which-$i.txt" "$ST" "$which" "$i" "$BIN" "$io0" "$io1" >> "$OUT" <<'PY'
import json, os, sys, hashlib
ol, met, st, which, rep, binp, io0, io1 = sys.argv[1:9]
o = json.load(open(ol))
m = {}
for line in open(met):
    k, _, v = line.partition(" ")
    try:
        m[k] = float(v)
    except ValueError:
        pass
def tree(sub):
    n = b = 0
    for dp, _, fs in os.walk(os.path.join(st, sub)):
        for f in fs:
            n += 1
            b += os.path.getsize(os.path.join(dp, f))
    return {"files": n, "bytes": b}
put_ok = o.get("put", {}).get("n")
o.pop("slow_requests", None)
wb = int(io1) - int(io0)
print(json.dumps({"rep": int(rep), "label": which, "bin_sha256": hashlib.sha256(open(binp, "rb").read()).hexdigest(),
                  "write_bytes": wb, "openloop": o, "put_ok": put_ok,
                  "write_bytes_per_put": (wb / put_ok) if put_ok else None,
                  "manifest": tree("manifest"), "seg": tree("seg"),
                  "metrics": {k: v for k, v in m.items() if k.startswith(("nmm_store_", "nmm_merge", "nmm_gc_", "nmm_maintenance", "nmm_commit", "nmm_http_req"))}}))
PY
        rm -rf "$ST"
    done
done
