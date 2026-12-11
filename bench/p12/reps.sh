#!/usr/bin/env bash
# Phase 1.2 formal retrieval evaluation: N alternating repetitions of baseline (A) and candidate (B)
# on the held-out query set (seed 2). Order alternates A,B / B,A per repetition.
# Usage: reps.sh A_BIN B_BIN STORE OUTDIR N  corpus-args...
set -euo pipefail
A=$1; B=$2; STORE=$3; OUT=$4; N=$5; shift 5
mkdir -p "$OUT"
here=$(dirname "$0")
{ echo "commit $(git -C "$here" rev-parse HEAD)"; sha256sum "$A" "$B"; nproc; rustc -V; uname -r; date -u +%FT%TZ; } > "$OUT/env.txt"
for r in $(seq 1 "$N"); do
  if (( r % 2 )); then order="A B"; else order="B A"; fi
  for w in $order; do
    bin=$A; [[ $w == B ]] && bin=$B
    python3 -I "$here/http_search.py" --bin "$bin" --store "$STORE" --seed 2 --out "$OUT/$w-r$r.json" "$@" 2>&1 | sed "s/^/[$w r$r] /"
  done
done
