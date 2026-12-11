#!/usr/bin/env bash
# Phase 1.6 V3 / R9-4: the Phase 1.5 disk-pressure set (bench-results/p1.5/disk-final): real
# ENOSPC on a 40 MiB tmpfs, then 8 injected faults, each on a fresh 40 MiB tmpfs.
# Usage: disk_runs.sh BIN MOUNTDIR OUTDIR
set -uo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; M=$2; OUT=$3
mkdir -p "$M" "$OUT"; : > "$OUT/faults.jsonl"
run() { mount -t tmpfs -o size=40m tmpfs "$M"; python3 -I bench/p15/disk_pressure.py "$BIN" "$M/store" "$@"; umount "$M"; }
run 1500 65536 --label enospc-real > "$OUT/enospc-real.json"
for f in backend.create_if_absent.before_sync@5=eio backend.create_if_absent.sync_dir@5=eio backend.put_file.before_rename@5=eio \
         store.commit.after_manifest@5=eio store.merge.before_upload@2=eio store.merge.before_manifest@2=err \
         store.gc.delete_segment@1=eio store.gc.delete_manifest@1=eio; do
    run 400 8192 --fault "$f" --label "fault:$f" >> "$OUT/faults.jsonl"
done
