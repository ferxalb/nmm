#!/usr/bin/env bash
# Alternating-order `nmm put --no-index` wall/CPU/RSS reps (fresh store each run, warm input).
# Usage: put_reps.sh A_BIN B_BIN N OUT.jsonl ns:dir:level:group ...
set -euo pipefail
A=$1; B=$2; N=$3; OUT=$4; shift 4
S=$(mktemp -d /home/user/stores/putreps-XXXX)
here=$(dirname "$0")
for wl in "$@"; do
  IFS=: read -r ns dir lvl grp <<<"$wl"
  for r in $(seq 1 "$N"); do
    if (( r % 2 )); then order="A B"; else order="B A"; fi
    for w in $order; do
      bin=$A; [[ $w == B ]] && bin=$B
      rm -rf "$S/st"; "$bin" init --store "$S/st" >/dev/null
      [[ $lvl != 3 || $grp != 0 ]] && "$bin" policy --store "$S/st" "$ns" --zstd-level "$lvl" --group-bytes "$grp" >/dev/null
      python3 -I "$here/measure.py" --label "$w:$wl:r$r" -- "$bin" put --store "$S/st" --no-index "$ns" "$dir/" 2>>"$OUT" >/dev/null
      "$bin" verify --store "$S/st" >/dev/null || { echo "VERIFY FAILED $w $wl r$r"; exit 1; }
    done
  done
done
rm -rf "$S"
