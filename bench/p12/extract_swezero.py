#!/usr/bin/env python3
"""nvidia SWE-Zero (OpenHands trajectories) parquet -> one JSONL file per trajectory, one message per
line (json.dumps(msg, ensure_ascii=False, sort_keys=True), same convention as the other extractors).
Path: OUT/<instance_id>/<trajectory_id>.jsonl. Usage: extract_swezero.py OUT_DIR parquet..."""
import json, os, sys
import pyarrow.parquet as pq
out = sys.argv[1]; n = 0; total = 0
for p in sys.argv[2:]:
    for b in pq.ParquetFile(p).iter_batches(batch_size=64, columns=["instance_id", "trajectory_id", "trajectory"]):
        for r in b.to_pylist():
            d = os.path.join(out, r["instance_id"].replace("/", "__")); os.makedirs(d, exist_ok=True)
            data = "".join(json.dumps(m, ensure_ascii=False, sort_keys=True) + "\n" for m in r["trajectory"]).encode()
            path = os.path.join(d, r["trajectory_id"].replace("/", "__") + ".jsonl")
            assert not os.path.exists(path), path
            with open(path, "wb") as f:
                f.write(data)
            n += 1; total += len(data)
print(n, "trajectories", total, "bytes")
