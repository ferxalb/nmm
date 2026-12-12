#!/usr/bin/env bash
# Phase 1 closure, R-23 diagnostic (no gate, not a B2 rerun). Hypothesis: the B2 candidate rep-1
# tail came from measuring a scale store immediately after building it (Phase 1.6 built
# scale-cand and started B2 rep 1 right after; churn_reps.sh reuses that store copy).
# For each of BUILDS fresh builds with one binary: build the scale store, then run the B2 churn
# workload (bench/p14/churn.py, cache 2, no --reference) RUNS times back to back, warm (no cache
# drop, as B2), then RUNS more times with the page cache dropped before each run (cold).
# The per-run p95 and the server's storage reads (server_io) show whether run 1 after a build is
# an outlier and whether that matches a cold page cache.
# Usage: r23_fresh.sh BIN STORE OUTDIR [BUILDS] [RUNS]
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; ST=$2; OUT=$3; BUILDS=${4:-2}; RUNS=${5:-4}
mkdir -p "$OUT"
sha256sum "$BIN" > "$OUT/binary.sha256"
CORP="--corpus source=bench-data/source --corpus trajs=bench-data/trajectories --corpus swesmith=bench-data/swesmith_trajs --corpus trajs_extra=bench-data/trajs_extra --corpus nebius5_11=bench-data/scale/nebius5_11 --corpus swesmith1_7=bench-data/scale/swesmith1_7 --corpus swezero=bench-data/scale/swezero --corpus swezero4_9=bench-data/scale/swezero4_9"
for b in $(seq 1 "$BUILDS"); do
  bench/p13_build_scale.sh "$BIN" "$ST" "$OUT/build$b.jsonl" > /dev/null
  for r in $(seq 1 "$RUNS"); do
    python3 -I bench/p14/churn.py --bin "$BIN" --store "$ST" --cache 2 $CORP --out "$OUT/b$b-warm-r$r.json"
  done
  for r in $(seq 1 "$RUNS"); do
    python3 -I bench/p14/churn.py --bin "$BIN" --store "$ST" --cache 2 $CORP --drop-caches --out "$OUT/b$b-cold-r$r.json"
  done
done
rm -rf "$ST"
python3 -I - "$OUT" <<'PY'
import glob, json, os, sys
out = sys.argv[1]
rows = []
for f in sorted(glob.glob(os.path.join(out, "b*-r*.json"))):
    d = json.load(open(f)); c = d["churn"]; l = c["latency"]; io = c.get("server_io", {})
    rows.append({"run": os.path.basename(f)[:-5], "p50_ms": round(l["p50_ms"], 3), "p95_ms": round(l["p95_ms"], 3),
                 "p99_ms": round(l["p99_ms"], 3), "max_ms": round(l["max_ms"], 3), "open_ms_total": c["final_cache_stats"]["open_ms_total"],
                 "server_read_bytes": io.get("read_bytes"), "server_write_bytes": io.get("write_bytes"), "hits_sha256": d["hits_sha256"]})
json.dump(rows, open(os.path.join(out, "summary.json"), "w"), indent=1)
for r in rows:
    print(json.dumps(r))
PY
