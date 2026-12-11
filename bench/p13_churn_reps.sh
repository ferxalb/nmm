#!/usr/bin/env bash
# Phase 1.3 Workstream B: alternating baseline/candidate cache-churn reps on the scale store
# (exact Phase 1.2 workload: bench/p12/cache_churn.py, cache 2, 8 namespaces x 150 queries).
# Usage: p13_churn_reps.sh BASE_BIN CAND_BIN STORE OUTDIR REPS
set -euo pipefail
cd "$(dirname "$0")/.."
A=$1; B=$2; ST=$3; OUT=$4; N=${5:-5}
mkdir -p "$OUT"
CORP="--corpus source=bench-data/source --corpus trajs=bench-data/trajectories --corpus swesmith=bench-data/swesmith_trajs --corpus trajs_extra=bench-data/trajs_extra --corpus nebius5_11=bench-data/scale/nebius5_11 --corpus swesmith1_7=bench-data/scale/swesmith1_7 --corpus swezero=bench-data/scale/swezero --corpus swezero4_9=bench-data/scale/swezero4_9"
sha256sum "$A" "$B" > "$OUT/binaries.sha256"
for i in $(seq 1 "$N"); do
  for who in base cand; do
    bin=$A; [ $who = cand ] && bin=$B
    python3 -I bench/p12/cache_churn.py --bin "$bin" --store "$ST" --cache 2 $CORP --out "$OUT/$who-r$i.json"
  done
done
echo REPS_DONE
