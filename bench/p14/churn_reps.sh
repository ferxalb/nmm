#!/usr/bin/env bash
# Phase 1.4 gate B2/B5: alternating baseline/candidate reps of the Phase 1.3 churn workload
# (8 namespaces x 150 queries, round-robin, cache 2) with peak RSS (VmHWM) and cgroup v1 peak.
# The binaries need separate copies of the store, because the candidate's index writer GCs the
# legacy `frags.ckpt` that the baseline reads (see docs/PHASE1.4.md, B2 method).
# Usage: churn_reps.sh BASE_BIN BASE_STORE CAND_BIN CAND_STORE OUTDIR REPS CGROUP_PARENT
# DROP_CACHES=1 drops the page cache before every run (cold opens). Phase 1.3 measured warm, so
# the gate run (B2) leaves it unset.
# REFERENCE=cand (default, the historical B2 method) runs the extra no-eviction reference server
# after candidate reps only, so the two arms differ in what precedes each run. Phase 1 closure:
# REFERENCE=both or REFERENCE=none makes the arms symmetric (diagnostics; the default is kept so
# that historical B2 results stay reproducible).
set -euo pipefail
cd "$(dirname "$0")/../.."
A=$1; AS=$2; B=$3; BS=$4; OUT=$5; N=${6:-5}; CG=${7:-}
mkdir -p "$OUT"
CORP="--corpus source=bench-data/source --corpus trajs=bench-data/trajectories --corpus swesmith=bench-data/swesmith_trajs --corpus trajs_extra=bench-data/trajs_extra --corpus nebius5_11=bench-data/scale/nebius5_11 --corpus swesmith1_7=bench-data/scale/swesmith1_7 --corpus swezero=bench-data/scale/swezero --corpus swezero4_9=bench-data/scale/swezero4_9"
sha256sum "$A" "$B" > "$OUT/binaries.sha256"
cgarg=(); [ -n "$CG" ] && cgarg=(--cgroup-parent "$CG")
for i in $(seq 1 "$N"); do
  for who in base cand; do
    bin=$A; st=$AS; ref=(); [ $who = cand ] && { bin=$B; st=$BS; }
    case ${REFERENCE:-cand} in
      both) ref=(--reference) ;;
      cand) [ $who = cand ] && ref=(--reference) ;;
      none) ;;
      *) echo "REFERENCE must be cand, both or none" >&2; exit 2 ;;
    esac
    python3 -I bench/p14/churn.py --bin "$bin" --store "$st" --cache 2 $CORP ${DROP_CACHES:+--drop-caches} "${cgarg[@]}" "${ref[@]}" --out "$OUT/$who-r$i.json"
  done
done
echo REPS_DONE
