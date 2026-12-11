#!/usr/bin/env bash
# Phase 1.5 V6: ingest regression, baseline vs candidate, ABBA reps.
# Each run initializes a fresh store, `put`s three pinned corpora (--no-index), then `index`es,
# and records wall time per step, stored bytes (segment and manifest files) and `nmm stats`.
# Compression and stored bytes must be identical between binaries; ingest wall time is judged
# with bench/p15/pni.py (path total_wall_s, --stat median, --margin-upper 1.10).
# Usage: ingest_reps.sh BASE_BIN CAND_BIN WORKDIR OUT.jsonl [REPS]
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE=$1; CAND=$2; W=$3; OUT=$4; REPS=${5:-5}
mkdir -p "$W"
for ((i = 0; i < REPS; i++)); do
    if ((i % 2 == 0)); then order="base cand"; else order="cand base"; fi
    for which in $order; do
        if [ "$which" = base ]; then BIN=$BASE; else BIN=$CAND; fi
        ST="$W/store-$which"
        rm -rf "$ST"
        sync
        python3 -I - "$BIN" "$ST" "$which" "$i" >> "$OUT" <<'PY'
import hashlib, json, os, subprocess, sys, time
binp, st, which, rep = sys.argv[1:5]
steps = [["init"], ["put", "--no-index", "trajs_extra", "bench-data/trajs_extra/"],
         ["put", "--no-index", "nebius5_11", "bench-data/scale/nebius5_11/"],
         ["put", "--no-index", "source", "bench-data/source/"], ["index"]]
walls = {}
for s in steps:
    t = time.perf_counter()
    subprocess.run([binp, s[0], "--store", st, *s[1:]], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    walls["-".join(s[:1] + s[2:3])] = round(time.perf_counter() - t, 4)
def tree(sub):
    n = b = 0
    for dp, _, fs in os.walk(os.path.join(st, sub)):
        for f in fs:
            n += 1
            b += os.path.getsize(os.path.join(dp, f))
    return {"files": n, "bytes": b}
stats = subprocess.run([binp, "stats", "--store", st], capture_output=True, text=True).stdout
print(json.dumps({"rep": int(rep), "label": which, "bin_sha256": hashlib.sha256(open(binp, "rb").read()).hexdigest(),
                  "walls": walls, "total_wall_s": round(sum(walls.values()), 4), "seg": tree("seg"), "manifest": tree("manifest"),
                  "index": tree("index"), "stats": stats}))
PY
        rm -rf "$ST"
    done
done
