#!/usr/bin/env python3
"""Real agent trajectories (nebius/SWE-agent-trajectories parquet) -> one JSONL file per trajectory, one message per line.
Usage: extract-trajectories.py OUT_DIR parquet..."""
import sys, os, json, pyarrow.parquet as pq
out = sys.argv[1]; os.makedirs(out, exist_ok=True); n = 0
for p in sys.argv[2:]:
    for b in pq.ParquetFile(p).iter_batches(batch_size=64, columns=["instance_id","model_name","trajectory"]):
        for r in b.to_pylist():
            d = os.path.join(out, r["instance_id"]); os.makedirs(d, exist_ok=True)
            name = f'{r["model_name"]}__{n:06d}.jsonl'
            with open(os.path.join(d, name), "w") as f:
                for m in r["trajectory"]:
                    f.write(json.dumps(m, ensure_ascii=False, sort_keys=True) + "\n")
            n += 1
print(n, "trajectories")
