#!/usr/bin/env bash
# Phase 1.6 acceptance campaign on the frozen candidate, run back to back on a quiet host.
# Performance steps first, then correctness campaigns (never concurrently).
# Usage: campaign.sh BASE_BIN CAND_BIN WORKDIR [STEPS...]
# Steps: build gwp99 b2 v6 r11 ingest v5 lme model sigkill disk overload
set -uo pipefail
cd "$(dirname "$0")/../.."
B=$1; C=$2; W=$3; shift 3
STEPS=${*:-"build gwp99 b2 v6 r11 ingest v5 lme model sigkill disk overload"}
R=bench-results/p1.6/accept
mkdir -p "$W" $R/b2 $R/r11 $R/v6 $R/crash
sha256sum "$B" "$C" > $R/campaign-binaries.sha256
step() { echo "== $(date -u +%FT%TZ) $*"; }
for s in $STEPS; do
  case $s in
    build) step build-scale-cand; bench/p13_build_scale.sh "$C" /home/user/stores/scale-cand $R/scale-build-cand.jsonl ;;
    gwp99) step gwp99; R9_WORK=$W/r9 bench/p15/r9_reps.sh "$B" "$C" $R/gwp99.jsonl 5 6000 4096 12 ;;
    b2) step b2; bench/p14/churn_reps.sh "$B" /home/user/stores/scale-base "$C" /home/user/stores/scale-cand $R/b2 5 "" ;;
    v6)
      step v6-hits
      for st in base cand; do
        for who in base cand; do
          bin=$B; [ $who = cand ] && bin=$C
          rm -rf $W/v6st; cp -a /home/user/stores/scale-$st $W/v6st
          python3 -I bench/p16/v6_hits.py --bin "$bin" --store $W/v6st --out $W/v6-$who-on-$st.json > $R/v6/$who-on-$st.txt
          if [ $who = cand ]; then
            python3 -I bench/p16/v6_hits.py --bin "$bin" --store $W/v6st --collector reference --out $W/v6-ref-on-$st.json > $R/v6/ref-on-$st.txt
          fi
        done
      done
      rm -rf $W/v6st
      for st in base cand; do
        python3 -I bench/p16/v6_compare.py $W/v6-base-on-$st.json $W/v6-cand-on-$st.json > $R/v6/compare-base-vs-cand-on-$st.json
        python3 -I bench/p16/v6_compare.py $W/v6-cand-on-$st.json $W/v6-ref-on-$st.json > $R/v6/compare-cand-vs-ref-on-$st.json
      done
      python3 -I bench/p16/v6_compare.py $W/v6-cand-on-base.json $W/v6-cand-on-cand.json > $R/v6/compare-cand-two-builds.json
      python3 -I bench/p16/v6_compare.py $W/v6-base-on-base.json $W/v6-base-on-cand.json > $R/v6/compare-base-two-builds.json ;;
    r11)
      step r11-cand; rm -rf $W/ov; cp -a /home/user/stores/scale-cand $W/ov
      bench/p15/overload_runs.sh "$C" $W/ov $R/r11/cand 30
      step r11-base; rm -rf $W/ov; cp -a /home/user/stores/scale-base $W/ov
      bench/p15/overload_runs.sh "$B" $W/ov $R/r11/base 30
      rm -rf $W/ov ;;
    ingest) step ingest; bench/p15/ingest_reps.sh "$B" "$C" $W/ingest $R/ingest.jsonl 5; rm -rf $W/ingest ;;
    v5) step v5; python3 -I bench/p15/v5_concurrent.py "$C" $W/v5 120 4 4 > $R/v5.json; rm -rf $W/v5 ;;
    lme)
      for x in base cand; do
        bin=$B; [ $x = cand ] && bin=$C
        step lme-$x; rm -rf $W/lme-$x
        t0=$(date +%s.%N)
        "$bin" bench longmemeval bench-data/longmemeval_s_cleaned.json --store $W/lme-$x > $R/v6/lme-$x.json 2> $R/v6/lme-$x.log
        echo "wall_s $(echo "$(date +%s.%N) - $t0" | bc)" >> $R/v6/lme-$x.log
        rm -rf $W/lme-$x
      done ;;
    model) step model-10000; NMM_MODEL_SEEDS=10000 cargo test -p nmm-core --release --test model -- --nocapture > $R/model-10000.txt 2>&1; tail -5 $R/model-10000.txt ;;
    sigkill) step sigkill; python3 -I bench/p15/sigkill_points.py "$C" $W/crash > $R/crash/sigkill.json 2> $R/crash/sigkill.err; rm -rf $W/crash ;;
    disk) step disk; python3 -I bench/p15/disk_pressure.py "$C" $W/disk > $R/disk_pressure.json 2> $R/disk_pressure.err; rm -rf $W/disk ;;
    overload) step overload-tests; cargo test -p nmm-cli --release --test overload > $R/overload-tests.txt 2>&1; tail -3 $R/overload-tests.txt ;;
  esac
done
step done
