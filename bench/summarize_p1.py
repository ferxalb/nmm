#!/usr/bin/env python3
"""Regenerate the Phase-1 ingest table from raw JSON in bench-results/p1 (no hand-copied numbers)."""
import json, glob, sys
pat = sys.argv[1] if len(sys.argv) > 1 else "bench-results/p1/traj-*.json"
print("| run | files | logical MB | physical MB | ratio | ingest MB/s | verify errs | byte-exact mismatches | cold recon GB/s | peak RSS MiB |"); print("|---|---|---|---|---|---|---|---|---|---|")
for f in sorted(glob.glob(pat)):
    d = json.load(open(f)); st = d["stats"]
    print(f'| {f.split("/")[-1][:-5]} | {d["files"]} | {d["input_bytes"]/1e6:.0f} | {st["physical_bytes"]/1e6:.1f} | {d["input_bytes"]/st["physical_bytes"]:.2f}x | {d["ingest"]["MBps"]:.0f} | {d["verify"]["errors"]} | {d["byte_for_byte"]["mismatches"]} | {d["reconstruct"]["runs"]["cold_verify"]["MBps"]/1e3:.2f} | {d["ingest"]["peak_rss_kib"]/1024:.0f} |')
