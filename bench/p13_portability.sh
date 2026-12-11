#!/usr/bin/env bash
# Phase 1.3 portability matrix. Prints one line per target: compiled / tests executed / result.
set -uo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER="qemu-aarch64 -L /usr/aarch64-linux-gnu"
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
echo "== x86_64-unknown-linux-gnu (native)"
cargo test --workspace --release 2>&1 | grep -E "^test result" | awk '{p+=$4; f+=$6} END {print "passed", p, "failed", f}'
echo "== aarch64-unknown-linux-gnu (cross + qemu-user)"
NMM_MODEL_SEEDS=16 cargo test --workspace --release --target aarch64-unknown-linux-gnu 2>&1 | grep -E "^test result|error\[|error:" | awk '/test result/ {p+=$4; f+=$6} /error/ {print} END {print "passed", p, "failed", f}'
echo "== x86_64-pc-windows-gnu (cross-compile only; no wine)"
cargo test --workspace --release --target x86_64-pc-windows-gnu --no-run 2>&1 | grep -E "^error|warning: unused|Finished" | head -5
for t in x86_64-apple-darwin aarch64-apple-darwin aarch64-pc-windows-gnullvm; do
  echo "== $t (cargo check)"; cargo check --workspace --release --target $t 2>&1 | grep -E "^error|Finished|failed to run custom build" | head -3
done
