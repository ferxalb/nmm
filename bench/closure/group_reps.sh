#!/bin/sh
# Phase 1 closure: ABBA reps of group_bench.py, baseline vs candidate.
# Usage: group_reps.sh BASE_BIN CAND_BIN OUT.jsonl REPS CLIENTS SIZE DUR
set -eu
BASE=$1 CAND=$2 OUT=$3 REPS=$4 C=$5 SIZE=$6 DUR=$7
HERE=$(dirname "$0"); W=${GB_WORK:-/tmp/nmm-gb}
mkdir -p "$W"; sha256sum "$BASE" "$CAND" > "$OUT.binaries.sha256"
i=0
while [ "$i" -lt "$REPS" ]; do
    if [ $((i % 2)) -eq 0 ]; then order="base cand"; else order="cand base"; fi
    for which in $order; do
        if [ "$which" = base ]; then bin=$BASE; else bin=$CAND; fi
        rm -rf "$W/$which"
        python3 -I "$HERE/group_bench.py" "$bin" "$W/$which" "$C" "$SIZE" "$DUR" "$which" | sed "s/^{/{\"rep\": $i, /" >> "$OUT"
        rm -rf "$W/$which"
    done
    i=$((i + 1))
done
