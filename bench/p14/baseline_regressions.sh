#!/usr/bin/env bash
# Phase 1.4: show that each regression test in crates/nmm-index/tests/regressions_p14.rs fails on
# the baseline (Phase 1.3, 4355268) and passes on the candidate.
# Usage: bench/p14/baseline_regressions.sh BASE_WORKTREE OUT.txt
set -uo pipefail
cd "$(dirname "$0")/../.."
B=$1; OUT=$2
cp crates/nmm-index/tests/regressions_p14.rs "$B/crates/nmm-index/tests/regressions_p14.rs"
{
  echo "# baseline: $(git -C "$B" rev-parse HEAD)"
  (cd "$B" && cargo test --release -p nmm-index --test regressions_p14 -- --test-threads=1 2>&1 | grep -E "^test |test result")
  echo "# candidate: $(git rev-parse HEAD) (+ working tree)"
  cargo test --release -p nmm-index --test regressions_p14 -- --test-threads=1 2>&1 | grep -E "^test |test result"
} | tee "$OUT"
rm -f "$B/crates/nmm-index/tests/regressions_p14.rs"
