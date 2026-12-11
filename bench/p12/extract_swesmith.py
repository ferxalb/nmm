#!/usr/bin/env python3
"""SWE-bench/SWE-smith-trajectories parquet -> one JSONL file per trajectory, one message per line
(same convention as bench/extract-trajectories.py: json.dumps(msg, ensure_ascii=False, sort_keys=True)).
Path: OUT/<instance_id>/<traj_id>.jsonl. Usage: extract_swesmith.py OUT_DIR parquet..."""
import json, os, sys
import pyarrow.parquet as pq
out = sys.argv[1]; n = 0; total = 0
for p in sys.argv[2:]:
    for b in pq.ParquetFile(p).iter_batches(batch_size=64, columns=["instance_id", "traj_id", "messages"]):
        for r in b.to_pylist():
            d = os.path.join(out, r["instance_id"]); os.makedirs(d, exist_ok=True)
            data = "".join(json.dumps(m, ensure_ascii=False, sort_keys=True) + "\n" for m in json.loads(r["messages"])).encode()
            with open(os.path.join(d, r["traj_id"] + ".jsonl"), "wb") as f:
                f.write(data)
            n += 1; total += len(data)
print(n, "trajectories", total, "bytes")
