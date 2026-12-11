#!/usr/bin/env bash
# Phase 1.4 gate C4: run fuzz targets for 30 min each, one lane per CPU, at nice 19.
# Usage: fuzz_campaign.sh LANE target... (corpora in /home/user/fuzz-run/<t>, seeds from
# `cargo run --manifest-path fuzz/Cargo.toml --bin gen_seeds` in /home/user/fuzz-corpus/<t>).
# The range target leaks its fixture on purpose (a OnceLock-held TempDir), so LeakSanitizer is off for it.
cd /home/user/nmm/fuzz
lane=$1; shift; mkdir -p "${FUZZ_LOG_DIR:-/tmp/nmm-fuzz-logs}"
for t in "$@"; do
  mkdir -p /home/user/fuzz-run/$t
  extra=""; [ "$t" = range ] && { extra="-detect_leaks=0"; export ASAN_OPTIONS=detect_leaks=0; }
  start=$(date -u +%FT%TZ)
  nice -n 19 cargo +nightly fuzz run -O $t /home/user/fuzz-run/$t /home/user/fuzz-corpus/$t -- -max_total_time=1800 -rss_limit_mb=4096 -print_final_stats=1 $extra > ${FUZZ_LOG_DIR:-/tmp/nmm-fuzz-logs}/$t.log 2>&1
  echo "$t exit=$? start=$start end=$(date -u +%FT%TZ)" >> ${FUZZ_LOG_DIR:-/tmp/nmm-fuzz-logs}/lane$lane.done
done
