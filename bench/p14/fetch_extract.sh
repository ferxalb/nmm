#!/usr/bin/env bash
# Phase 1.4: reproduce the Phase 1.2/1.3 corpora from pinned downloads (bench/p12/fetch_p12.sh) and
# the documented shard -> corpus mapping (bench-results/p1.2/datasets.json). Run from a worktree
# whose Cargo.lock is the baseline's: the `source` corpus is the crate set of that lockfile.
# Usage: bench/p14/fetch_extract.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
D=bench-data
bench/p12/fetch_p12.sh nebius 0 11
bench/p12/fetch_p12.sh swesmith 0 7
bench/p12/fetch_p12.sh swezero 0 9
bench/fetch-datasets.sh source
ex() { out=$1; shift; [ -d "$out" ] && { echo "have $out"; return; }; python3 -I "$@" ; }
shards() { local p=$1 lo=$2 hi=$3; for i in $(seq "$lo" "$hi"); do printf "%s-%05d.parquet " "$p" "$i"; done; }
ex $D/trajectories      bench/extract-trajectories.py $D/trajectories $(shards $D/traj/train 0 1)
ex $D/trajs_extra       bench/extract-trajectories.py $D/trajs_extra $(shards $D/traj/train 2 4)
ex $D/scale/nebius5_11  bench/extract-trajectories.py $D/scale/nebius5_11 $(shards $D/traj/train 5 11)
ex $D/swesmith_trajs    bench/p12/extract_swesmith.py $D/swesmith_trajs $(shards $D/swesmith/tool 0 0)
ex $D/scale/swesmith1_7 bench/p12/extract_swesmith.py $D/scale/swesmith1_7 $(shards $D/swesmith/tool 1 7)
ex $D/scale/swezero     bench/p12/extract_swezero.py $D/scale/swezero $(shards $D/swezero/train 0 3)
ex $D/scale/swezero4_9  bench/p12/extract_swezero.py $D/scale/swezero4_9 $(shards $D/swezero/train 4 9)
for c in source trajectories swesmith_trajs trajs_extra scale/nebius5_11 scale/swesmith1_7 scale/swezero scale/swezero4_9; do
  echo "$c $(python3 -I bench/p12/dataset_manifest.py $D/$c)"
done
echo FETCH_EXTRACT_DONE
