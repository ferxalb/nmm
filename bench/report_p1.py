#!/usr/bin/env python3
"""Print every Phase-1 table from raw JSON in bench-results/p1 (nothing is hand-copied into docs/PHASE1.md)."""
import json, glob, statistics as S
J = lambda f: json.load(open(f))
print("### T1. Trajectory compression frontier (real SWE-agent trajectories, 871,666,461 B, 13,340 files, 596 task groups)\n")
print("| config | physical MB | ratio | ingest MB/s | rand-object read p50 / p95 / p99 ms | read amp |"); print("|---|---|---|---|---|---|")
order = ["pipe64", "g256k", "g1m", "g1m-l9", "g4m", "g16m", "g4m-l9", "g4m-l19"]
for n in order:
    d = J(f"bench-results/p1/traj-{n}.json"); st = d["stats"]; r = d["random_object_read"]; l = r["latency"]
    print(f'| {n} | {st["physical_bytes"]/1e6:.1f} | **{d["input_bytes"]/st["physical_bytes"]:.2f}x** | {d["ingest"]["MBps"]:.0f} | {l["p50_ms"]:.2f} / {l["p95_ms"]:.2f} / {l["p99_ms"]:.2f} | {r["read_amplification_compressed"]:.2f} |')
b = J("bench-results/p1/base-traj-64k.json"); print(f'| Phase-0 binary, 64 KiB (flat layout) | {b["stats"]["physical_bytes"]/1e6:.1f} | {b["input_bytes"]/b["stats"]["physical_bytes"]:.2f}x | {b["ingest"]["MBps"]:.0f} | n/a | n/a |')
b = J("bench-results/p1/base-traj-4k.json"); print(f'| Phase-0 binary, 4 KiB (flat layout) | {b["stats"]["physical_bytes"]/1e6:.1f} | {b["input_bytes"]/b["stats"]["physical_bytes"]:.2f}x | {b["ingest"]["MBps"]:.0f} | n/a | n/a |')
z = J("bench-results/p1/zstd-baselines-traj.json"); c = J("bench-results/p1/ceiling-traj.json"); e = J("bench-results/p1/explore-traj.json")
print("\n### T2. Reference compressors on the same bytes (no NMM overhead, no integrity, mostly no random access)\n")
print("| method | ratio | random access? |"); print("|---|---|---|")
for k, lab, ra in [("per_file_zstd3", "per-file zstd-3", "yes (1 file)"), ("grouped_16files_zstd3", "seekable-style, 16 files/frame, zstd-3", "yes (16 files)"), ("grouped_256files_zstd3", "seekable-style, 256 files/frame, zstd-3", "yes (256 files)"),
                   ("whole_stream_zstd3_long27", "whole-stream zstd-3 --long=27", "no"), ("whole_stream_zstd19_long27", "whole-stream zstd-19 --long=27", "no")]:
    print(f"| {lab} | {z[k]['ratio']:.2f}x | {ra} |")
print(f'| per-task-group zstd-22 long27 | {c["per_instance_group_zstd22_long27"]:.2f}x | yes (1 task group, ≤7 MB) |'); print(f'| per-task-group xz -9e | {c["per_instance_group_xz9e"]:.2f}x | yes (1 task group) |')
for k, v in e.items():
    if isinstance(v, dict) and "ratio" in v: print(f"| (explore, 90% held-out) {k} | {v['ratio']}x | per-file |")
print("\n### T3. Ingest, repeated alternately (MB/s of logical input, fsync-durable, 4 vCPU)\n"); print("| corpus | path | runs | mean | sd | peak RSS MiB |"); print("|---|---|---|---|---|---|")
for lab, pat in [("real trajectories (13,340 small files)", "ingestrep-traj-{}-r*"), ("tantivy history, 68 snapshots (32,932 files, 2.13 GB)", "hist-{}-r*")]:
    for m in ("serial", "pipe"):
        fs = sorted(glob.glob(f"bench-results/p1/{pat.format(m)}.json")); v = [J(f)["ingest"]["MBps"] for f in fs]; rss = max(J(f)["ingest"]["peak_rss_kib"] for f in fs) / 1024
        print(f'| {lab} | {"Phase-0 serial" if m=="serial" else "pipelined"} | {", ".join(str(round(x)) for x in v)} | {S.mean(v):.0f} | {S.stdev(v):.0f} | {rss:.0f} |')
h = J("bench-results/p1/hist-pipe-r1.json"); print(f'\nRepository history: {h["input_bytes"]:,} B → {h["stats"]["physical_bytes"]:,} B = **{h["input_bytes"]/h["stats"]["physical_bytes"]:.1f}x** (verify errors {h["verify"]["errors"]}, byte-for-byte mismatches {h["byte_for_byte"]["mismatches"]} over {h["byte_for_byte"]["files_checked"]:,} file versions).')
print("\n### T4. Retrieval on real multi-namespace store (docs + tantivy source + trajectories; 309,937 fragments)\n"); print("| namespace | warm p50 / p95 / p99 ms, text delivered (8 KiB budget) | refs-only p95 ms |"); print("|---|---|---|")
for ns in ("docs", "src", "traj"):
    d = J(f"bench-results/p1/search-ms-{ns}.json"); l = d["warm_with_text"]["latency"]; print(f'| {ns} | {l["p50_ms"]:.2f} / {l["p95_ms"]:.2f} / {l["p99_ms"]:.2f} | {d["warm_refs_only"]["latency"]["p95_ms"]:.2f} |')
cr = J("bench-results/p1/crash.json"); r = cr["B_put_sigkill"]["rounds"]
print(f'\n### T5. Crash (SIGKILL)\n\nA: {cr["A_serve_sigkill"]["final_acked"]} acknowledged HTTP writes, {cr["A_serve_sigkill"]["final_lost_acked"]} lost. B: {sum(x["killed"] for x in r)}/{len(r)} puts killed mid-ingest; all-or-nothing in every round: {cr["B_put_sigkill"]["all_atomic"]}; deep-verify clean: {cr["B_put_sigkill"]["all_verified"]}.')
