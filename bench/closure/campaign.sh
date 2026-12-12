#!/usr/bin/env bash
# Phase 1 closure acceptance campaign on the frozen candidate (docs/PHASE1_CLOSURE_PLAN.md).
# Same procedures as bench/p16/campaign.sh; results go to bench-results/phase1-closure/accept/.
# Performance steps run back to back on a quiet host, never concurrently with anything else.
# Usage: campaign.sh BASE16_BIN PREV_BIN CAND_BIN WORKDIR [STEPS...]
#   BASE16_BIN  Phase 1.4 baseline (nmm-base16), the denominator of R9-3 / G-FRESH / G-MAINT
#   PREV_BIN    previous accepted candidate (87ecf72), the comparison binary for V6' and R11-3
# Steps: build r93 r11 v6 v5 lme
set -uo pipefail
cd "$(dirname "$0")/../.."
B=$1; P=$2; C=$3; W=$4; shift 4
STEPS=${*:-"build r93 r11 v6 v5 lme"}
R=bench-results/phase1-closure/accept
S=/home/user/stores
mkdir -p "$W" "$S" $R/r11 $R/v6
sha256sum "$B" "$P" "$C" > $R/campaign-binaries.sha256
step() { echo "== $(date -u +%FT%TZ) $*"; }
for s in $STEPS; do
  case $s in
    build)
      step build-scale-base16; bench/p13_build_scale.sh "$B" $S/scale-base16 $R/scale-build-base16.jsonl
      step build-scale-prev; bench/p13_build_scale.sh "$P" $S/scale-prev $R/scale-build-prev.jsonl
      step build-scale-cand; bench/p13_build_scale.sh "$C" $S/scale-cand $R/scale-build-cand.jsonl ;;
    r93)
      step r9-3; bench/p16/r9_abba.sh "$B" "$C" $S/scale-base16 $W/r93 $R/r9-3.jsonl 5 300
      python3 bench/p15/pni.py $R/r9-3.jsonl write_bytes_per_put --stat mean > $R/r9-3-pni.json ;;
    r11)
      step r11-cand; rm -rf $W/ov; cp -a $S/scale-cand $W/ov
      bench/p15/overload_runs.sh "$C" $W/ov $R/r11/cand 30
      step r11-prev; rm -rf $W/ov; cp -a $S/scale-prev $W/ov
      bench/p15/overload_runs.sh "$P" $W/ov $R/r11/prev 30
      rm -rf $W/ov ;;
    v6)
      step v6-hits
      for st in prev cand; do
        for who in prev cand; do
          bin=$P; [ $who = cand ] && bin=$C
          rm -rf $W/v6st; cp -a $S/scale-$st $W/v6st
          python3 -I bench/p16/v6_hits.py --bin "$bin" --store $W/v6st --out $W/v6-$who-on-$st.json > $R/v6/$who-on-$st.txt
          if [ $who = cand ]; then
            python3 -I bench/p16/v6_hits.py --bin "$bin" --store $W/v6st --collector reference --out $W/v6-ref-on-$st.json > $R/v6/ref-on-$st.txt
          fi
        done
      done
      rm -rf $W/v6st
      for st in prev cand; do
        python3 -I bench/p16/v6_compare.py $W/v6-prev-on-$st.json $W/v6-cand-on-$st.json > $R/v6/compare-prev-vs-cand-on-$st.json
        python3 -I bench/p16/v6_compare.py $W/v6-cand-on-$st.json $W/v6-ref-on-$st.json > $R/v6/compare-cand-vs-ref-on-$st.json
      done
      python3 -I bench/p16/v6_compare.py $W/v6-cand-on-prev.json $W/v6-cand-on-cand.json > $R/v6/compare-cand-two-builds.json ;;
    v5) step v5; python3 -I bench/p15/v5_concurrent.py "$C" $W/v5 120 4 4 > $R/v5.json; rm -rf $W/v5 ;;
    lme)
      for x in prev cand; do
        bin=$P; [ $x = cand ] && bin=$C
        step lme-$x; rm -rf $W/lme-$x
        t0=$(date +%s.%N)
        "$bin" bench longmemeval bench-data/longmemeval_s_cleaned.json --store $W/lme-$x > $R/v6/lme-$x.json 2> $R/v6/lme-$x.log
        echo "wall_s $(echo "$(date +%s.%N) - $t0" | bc)" >> $R/v6/lme-$x.log
        rm -rf $W/lme-$x
      done ;;
  esac
done
step done
