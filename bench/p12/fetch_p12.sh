#!/usr/bin/env bash
# Phase 1.2 dataset fetch: every URL is pinned to an immutable Hugging Face commit, and the
# SHA-256 of every downloaded file is appended to bench-data/p12-downloads.sha256.
# Usage: bench/p12/fetch_p12.sh [nebius|swesmith|swezero|all] [first_shard] [last_shard]
set -euo pipefail
cd "$(dirname "$0")/../.."
D=bench-data; mkdir -p "$D/traj" "$D/swesmith" "$D/swezero"
what=${1:-all}; lo=${2:-0}; hi=${3:-7}
NEBIUS=68195a1450865274106246d0d0296a1d6807b88e   # nebius/SWE-agent-trajectories (CC-BY-4.0)
SMITH=08e109b4a59eaeebf80e4675cd125d42e7ac99a4    # SWE-bench/SWE-smith-trajectories (MIT)
ZERO=7b3cd106d00f60918e722d33a1d74bc67072a7ea     # nvidia/SWE-Zero-openhands-trajectories (CC-BY-4.0)
get() { [ -s "$2" ] && return 0; curl -sfL --retry 5 --retry-delay 3 -o "$2.part" "$1" && mv "$2.part" "$2" && sha256sum "$2" >> "$D/p12-downloads.sha256"; }
if [[ $what == nebius || $what == all ]]; then
  for i in $(seq "$lo" "$hi"); do n=$(printf %05d "$i"); get "https://huggingface.co/datasets/nebius/SWE-agent-trajectories/resolve/$NEBIUS/data/train-$n-of-00012.parquet" "$D/traj/train-$n.parquet"; done
fi
if [[ $what == swesmith || $what == all ]]; then
  for i in $(seq "$lo" "$hi"); do n=$(printf %05d "$i"); get "https://huggingface.co/datasets/SWE-bench/SWE-smith-trajectories/resolve/$SMITH/data/tool-$n-of-00008.parquet" "$D/swesmith/tool-$n.parquet"; done
fi
if [[ $what == swezero || $what == all ]]; then
  for i in $(seq "$lo" "$hi"); do n=$(printf %05d "$i"); get "https://huggingface.co/datasets/nvidia/SWE-Zero-openhands-trajectories/resolve/$ZERO/data/train-$n-of-00064.parquet" "$D/swezero/train-$n.parquet"; done
fi
