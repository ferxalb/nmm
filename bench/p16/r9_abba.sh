#!/usr/bin/env bash
# Phase 1.6 R9-3 / G-FRESH / G-MAINT acceptance driver. ABBA order over REPS reps; each run is
# bench/p16/mix_run.py (the r9_mix.sh primary window, plus drain and a /metrics/lite poller when
# the binary has the endpoint). Usage: r9_abba.sh BASE CAND SRC WORK OUT.jsonl [REPS] [DUR]
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE=$1; CAND=$2; SRC=$3; W=$4; OUT=$5; REPS=${6:-5}; DUR=${7:-300}
for ((i = 0; i < REPS; i++)); do
    if ((i % 2 == 0)); then order="base cand"; else order="cand base"; fi
    for which in $order; do
        if [ "$which" = base ]; then BIN=$BASE; else BIN=$CAND; fi
        python3 bench/p16/mix_run.py --bin "$BIN" --src "$SRC" --work "$W" --label "$which" --rep "$i" --dur "$DUR" >> "$OUT"
        rm -rf "$W/store"
    done
done
