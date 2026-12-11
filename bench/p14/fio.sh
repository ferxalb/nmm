#!/usr/bin/env bash
# Phase 1.4 P1-B: device characterization with fio, on the filesystem that holds the stores.
# Each job matches an NMM access pattern:
#   seqwrite-1m      segment and pack writes (buffered, one fsync at the end)
#   append-fdatasync 4 KiB appends with fdatasync after each (side log, small commits)
#   randread-4k-direct  cold chunk reads (O_DIRECT, so the page cache is bypassed)
#   randread-4k-qd16    the same at queue depth 16 (libaio), i.e. concurrent cold readers
#   randwrite-4k-direct small random writes (no NMM path does this; reference only)
# Usage: fio.sh DIR OUTDIR REPS
set -euo pipefail
D=$1; OUT=$2; N=${3:-5}
mkdir -p "$D" "$OUT"
fio --version > "$OUT/fio-version.txt"
for i in $(seq 1 "$N"); do
  fio --directory="$D" --output-format=json+ --output="$OUT/fio-r$i.json" \
    --name=seqwrite-1m --rw=write --bs=1M --size=1G --end_fsync=1 --ioengine=psync --stonewall \
    --name=append-fdatasync --rw=write --bs=4k --size=16M --fdatasync=1 --ioengine=psync --stonewall \
    --name=randread-4k-direct --rw=randread --bs=4k --size=1G --direct=1 --ioengine=psync --runtime=20 --time_based --stonewall \
    --name=randread-4k-qd16 --rw=randread --bs=4k --size=1G --direct=1 --ioengine=libaio --iodepth=16 --runtime=20 --time_based --stonewall \
    --name=randwrite-4k-direct --rw=randwrite --bs=4k --size=1G --direct=1 --ioengine=psync --runtime=20 --time_based --stonewall
  rm -f "$D"/*.0.0
done
echo FIO_DONE
