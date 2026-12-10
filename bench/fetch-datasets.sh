#!/usr/bin/env bash
# Fetch NMM Phase-0 benchmark datasets at pinned revisions into ./bench-data (gitignored).
# Usage: bench/fetch-datasets.sh [all|longmemeval|models|history|source]
set -euo pipefail
cd "$(dirname "$0")/.."
D=bench-data; mkdir -p "$D"
what="${1:-all}"
HF=https://huggingface.co

fetch() { # url dest
  [ -s "$2" ] && { echo "have $2"; return; }
  curl -fL --retry 4 --retry-delay 3 -o "$2.part" "$1" && mv "$2.part" "$2"
}

if [[ $what == all || $what == longmemeval ]]; then
  # LongMemEval (ICLR 2025), cleaned release, pinned dataset revision.
  fetch "$HF/datasets/xiaowu0162/longmemeval-cleaned/resolve/98d7416c24c778c2fee6e6f3006e7a073259d48f/longmemeval_s_cleaned.json" "$D/longmemeval_s_cleaned.json"
fi

if [[ $what == all || $what == models ]]; then
  # Two related checkpoints (base vs instruct fine-tune) — model-checkpoint workload.
  mkdir -p "$D/models"
  fetch "$HF/HuggingFaceTB/SmolLM2-135M/resolve/93efa2f097d58c2a74874c7e644dbc9b0cee75a2/model.safetensors" "$D/models/smollm2-135m-base.safetensors"
  fetch "$HF/HuggingFaceTB/SmolLM2-135M-Instruct/resolve/12fd25f77366fa6b3b4b768ec3050bf629380bac/model.safetensors" "$D/models/smollm2-135m-instruct.safetensors"
fi

if [[ $what == all || $what == history ]]; then
  # Repository history: N evenly spaced first-parent snapshots of tantivy between two tags.
  N="${NMM_HISTORY_SNAPSHOTS:-160}"
  [ -d "$D/tantivy.git" ] || git clone --bare --filter=blob:none https://github.com/quickwit-oss/tantivy "$D/tantivy.git"
  mkdir -p "$D/history"
  mapfile -t commits < <(git -C "$D/tantivy.git" rev-list --first-parent --reverse 17d5869ad61ea9f1072ef40546ddcada3a14b067..a22c1b184e861d1065b964bb45f013ef8945dae4)
  total=${#commits[@]}; step=$(( (total + N - 1) / N )); i=0
  for ((c=0; c<total; c+=step)); do
    sha=${commits[$c]}; out="$D/history/$(printf %04d $i)-${sha:0:10}"
    if [ ! -d "$out" ]; then mkdir -p "$out"; git -C "$D/tantivy.git" archive "$sha" | tar -x -C "$out"; fi
    i=$((i+1))
  done
  echo "history: $i snapshots of $total commits"; du -sh "$D/history"
fi

if [[ $what == all || $what == source ]]; then
  # Real-world Rust source: every crate in this workspace's Cargo.lock (pinned by the lockfile).
  cargo fetch --locked >/dev/null
  reg=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ | head -1)
  mkdir -p "$D/source"
  for c in $(cargo metadata --format-version 1 --locked | python3 -c 'import json,sys; [print(p["name"]+"-"+p["version"]) for p in json.load(sys.stdin)["packages"] if p["source"]]'); do
    [ -d "$reg/$c" ] && [ ! -d "$D/source/$c" ] && cp -r "$reg/$c" "$D/source/$c"
  done
  du -sh "$D/source"
fi
