#!/usr/bin/env bash
# Phase 1.5 timed campaign, run back to back on a quiet host (no other jobs).
# Usage: campaign.sh BASE_BIN CAND_BIN WORKDIR [STEPS...]
# Steps (default: all, in this order): r9sustained r9bounded b2 r11 ingest v5 lme r9mix
set -uo pipefail
cd "$(dirname "$0")/../.."
B=$1; C=$2; W=$3; shift 3
STEPS=${*:-"r9sustained r9bounded b2 r11 ingest v5 lme r9mix"}
R=bench-results/p1.5
mkdir -p "$W" $R/r9 $R/b2 $R/r11 $R/v5 $R/v6
sha256sum "$B" "$C" > $R/campaign-binaries.sha256
step() { echo "== $(date -u +%FT%TZ) $*"; }
for s in $STEPS; do
  case $s in
    r9sustained) step r9sustained; R9_WORK=$W/r9 bench/p15/r9_reps.sh "$B" "$C" $R/r9/sustained.jsonl 5 6000 4096 12 ;;
    r9bounded) step r9bounded; python3 -I bench/p15/r9_bounded.py "$C" $W/bounded-s 480 100 4096 30 5 4 > $R/r9/bounded.json ;;
    b2) step b2; bench/p14/churn_reps.sh "$B" /home/user/stores/scale-base "$C" /home/user/stores/scale-cand $R/b2 5 "" ;;
    r11)
      step r11-cand; rm -rf $W/ov; cp -a /home/user/stores/scale-cand $W/ov
      bench/p15/overload_runs.sh "$C" $W/ov $R/r11/cand 30
      step r11-base; rm -rf $W/ov; cp -a /home/user/stores/scale-base $W/ov
      bench/p15/overload_runs.sh "$B" $W/ov $R/r11/base 30
      rm -rf $W/ov ;;
    ingest) step ingest; bench/p15/ingest_reps.sh "$B" "$C" $W/ingest $R/v6/ingest.jsonl 5 ;;
    v5) step v5; python3 -I bench/p15/v5_concurrent.py "$C" $W/v5 120 4 4 > $R/v5/v5.json ;;
    lme)
      for x in base cand; do
        bin=$B; [ $x = cand ] && bin=$C
        step lme-$x; rm -rf $W/lme-$x
        t0=$(date +%s.%N)
        "$bin" bench longmemeval bench-data/longmemeval_s_cleaned.json --store $W/lme-$x > $R/v6/lme-$x.json 2> $R/v6/lme-$x.log
        echo "wall_s $(echo "$(date +%s.%N) - $t0" | bc)" >> $R/v6/lme-$x.log
        rm -rf $W/lme-$x
      done ;;
    r9mix) step r9mix; bench/p15/r9_mix.sh "$B" "$C" /home/user/stores/scale-base $W/mix $R/r9/mix.jsonl 5 300 600 ;;
  esac
done
step done
