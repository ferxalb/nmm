#!/bin/sh
# Phase 1.5 R-9: alternating (ABBA) reps of r9_sustained.py, baseline vs candidate.
# Usage: r9_reps.sh BASE_BIN CAND_BIN OUT.jsonl REPS N SIZE SETTLE [extra serve args...]
# R9_REP0=K (Phase 1 closure, default 0) numbers the reps K..K+REPS-1 and keeps the ABBA order of
# that numbering, to extend an earlier campaign.
set -eu
BASE=$1 CAND=$2 OUT=$3 REPS=$4 N=$5 SIZE=$6 SETTLE=$7
shift 7
HERE=$(dirname "$0")
W=${R9_WORK:-/tmp/nmm-r9}
mkdir -p "$W"
i=${R9_REP0:-0}
END=$((i + REPS))
while [ "$i" -lt "$END" ]; do
    if [ $((i % 2)) -eq 0 ]; then order="base cand"; else order="cand base"; fi
    for which in $order; do
        if [ "$which" = base ]; then bin=$BASE; else bin=$CAND; fi
        python3 -I "$HERE/r9_sustained.py" "$bin" "$W/$which" "$N" "$SIZE" "$SETTLE" "$which" "$@" | sed "s/^{/{\"rep\": $i, /" >> "$OUT"
        rm -rf "$W/$which"
    done
    i=$((i + 1))
done
