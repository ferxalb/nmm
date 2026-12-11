#!/usr/bin/env bash
# Phase 1.3: rebuild the Phase 1.2 8-namespace scale store (same order as
# bench-results/p1.2/scale-build.jsonl) with a given binary. Usage: p13_build_scale.sh BIN STORE OUT.jsonl
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=$1; ST=$2; OUT=$3
M="python3 -I bench/p12/measure.py"
rm -rf "$ST"; : > "$OUT"
$M --label init -- "$BIN" init --store "$ST" 2>>"$OUT"
for p in source:source trajs:trajectories swesmith:swesmith_trajs trajs_extra:trajs_extra nebius5_11:scale/nebius5_11 swesmith1_7:scale/swesmith1_7 swezero:scale/swezero; do
  ns=${p%%:*}; d=${p#*:}
  $M --label put-scale-$ns -- "$BIN" put --store "$ST" --no-index "$ns" "bench-data/$d/" >/dev/null 2>>"$OUT"
done
$M --label index-scale -- "$BIN" index --store "$ST" >/dev/null 2>>"$OUT"
$M --label put-scale-swezero4_9 -- "$BIN" put --store "$ST" --no-index swezero4_9 bench-data/scale/swezero4_9/ >/dev/null 2>>"$OUT"
$M --label index-scale-incremental -- "$BIN" index --store "$ST" >/dev/null 2>>"$OUT"
echo BUILD_SCALE_DONE
