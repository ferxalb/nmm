#!/usr/bin/env bash
# Phase 1.3 validation batch for a candidate binary vs the baseline on the scale store.
# Usage: p13_validate.sh BASE CAND STORE OUTDIR
set -uo pipefail
cd "$(dirname "$0")/.."
A=$1; B=$2; ST=$3; O=$4; mkdir -p "$O"
NS="source trajs swesmith trajs_extra nebius5_11 swesmith1_7 swezero swezero4_9"
CORP="--corpus source=bench-data/source --corpus trajs=bench-data/trajectories --corpus swesmith=bench-data/swesmith_trajs --corpus trajs_extra=bench-data/trajs_extra --corpus nebius5_11=bench-data/scale/nebius5_11 --corpus swesmith1_7=bench-data/scale/swesmith1_7 --corpus swezero=bench-data/scale/swezero --corpus swezero4_9=bench-data/scale/swezero4_9"
{ git rev-parse HEAD; sha256sum "$A" "$B"; nproc; uname -r; df -T "$ST" | tail -1; cat /sys/fs/cgroup/cpu.max 2>/dev/null; date -u +%FT%TZ; } > "$O/env.txt"
# 1. first open of each namespace from a cold page cache (CLI search; whole-process wall time)
: > "$O/cold-open.txt"
for who in A B; do bin=$A; [ $who = B ] && bin=$B
  for ns in $NS; do
    sync; echo 3 > /proc/sys/vm/drop_caches
    t0=$(date +%s%N); NMM_INDEX_PROFILE_OPEN=1 $bin search --store "$ST" --no-refresh --refs-only $ns "error traceback" -k 10 >/dev/null 2>"$O/.err"; t1=$(date +%s%N)
    echo "$who cold ns=$ns wall_ms=$(( (t1-t0)/1000000 )) $(grep 'nmm-index open' "$O/.err" | cut -d' ' -f3-)" >> "$O/cold-open.txt"
    t0=$(date +%s%N); $bin search --store "$ST" --no-refresh --refs-only $ns "error traceback" -k 10 >/dev/null 2>&1; t1=$(date +%s%N)
    echo "$who warm ns=$ns wall_ms=$(( (t1-t0)/1000000 ))" >> "$O/cold-open.txt"
  done
done
# 2. held-out hit-list equivalence, single-namespace + union (seed 2), one rep each
python3 -I bench/p12/http_search.py --bin "$A" --store "$ST" --seed 2 --queries 300 $CORP --out "$O/heldout-A.json" > "$O/heldout-A.log" 2>&1
python3 -I bench/p12/http_search.py --bin "$B" --store "$ST" --seed 2 --queries 300 $CORP --out "$O/heldout-B.json" > "$O/heldout-B.log" 2>&1
python3 -I bench/p12/http_search.py --bin "$A" --store "$ST" --seed 2 --queries 100 --union $CORP --out "$O/union-A.json" > "$O/union-A.log" 2>&1
python3 -I bench/p12/http_search.py --bin "$B" --store "$ST" --seed 2 --queries 100 --union $CORP --out "$O/union-B.json" > "$O/union-B.log" 2>&1
python3 -I bench/p12/compare_hits.py "$O/heldout-A.json" "$O/heldout-B.json" > "$O/heldout-compare.txt" 2>&1
python3 -I bench/p12/compare_hits.py "$O/union-A.json" "$O/union-B.json" > "$O/union-compare.txt" 2>&1
# 3. working sets larger than the cache
for d in sequential uniform zipf bursty; do
  for c in 2 4; do python3 -I bench/p13_cache_dist.py --bin "$B" --store "$ST" --cache $c --dist $d $CORP --out "$O/dist-$d-c$c-B.json" >> "$O/dist.log" 2>&1; done
  python3 -I bench/p13_cache_dist.py --bin "$A" --store "$ST" --cache 2 --dist $d --no-ref $CORP --out "$O/dist-$d-c2-A.json" >> "$O/dist.log" 2>&1
done
echo VALIDATE_DONE
