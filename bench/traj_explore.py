#!/usr/bin/env python3
"""Random-access trajectory compression design space on real data. Train/test split for dictionaries (train = every 10th file, test = rest)."""
import sys, os, time, json, hashlib, zstandard as z
root = sys.argv[1]; files = sorted(os.path.join(d, f) for d, _, fs in os.walk(root) for f in fs)
train = files[::10]; test = [f for i, f in enumerate(files) if i % 10]
data = {f: open(f, "rb").read() for f in files}
L = sum(len(data[f]) for f in test); res = {"test_files": len(test), "test_logical": L}
def rep(k, n, extra=None): res[k] = {"bytes": n, "ratio": round(L / n, 2), **(extra or {})}; print(k, res[k], flush=True)
c3 = z.ZstdCompressor(level=3); rep("per_file_zstd3", sum(len(c3.compress(data[f])) for f in test))
for dsz in (16<<10, 112<<10, 1<<20):
    t=time.time(); d = z.train_dictionary(dsz, [data[f] for f in train]); tt=time.time()-t
    for lvl in (3, 9):
        c = z.ZstdCompressor(level=lvl, dict_data=d); rep(f"per_file_dict{dsz>>10}k_zstd{lvl}", sum(len(c.compress(data[f])) for f in test), {"train_s": round(tt,1)})
# cross-file delta: base = most similar earlier test file (shingle sketch), zstd with base as prefix (depth 1: bases stored standalone w/ dict)
def sketch(b, k=16):
    return {hashlib.blake2b(b[i:i+64], digest_size=8).digest() for i in range(0, len(b)-64, 512)}
d = z.train_dictionary(112<<10, [data[f] for f in train]); cd = z.ZstdCompressor(level=3, dict_data=d)
inv = {}; sk = {}; n_delta = 0; total = 0; nbase = 0
for f in test:
    b = data[f]; s = sketch(b); sk[f] = s
    votes = {}
    for h in s:
        for g in inv.get(h, ()): votes[g] = votes.get(g, 0) + 1
    best = max(votes, key=votes.get) if votes else None
    solo = len(cd.compress(b))
    if best and votes[best] > 4 and len(data[best]) < (8<<20):
        dd = z.ZstdCompressionDict(data[best], dict_type=z.DICT_TYPE_RAWCONTENT)
        cx = z.ZstdCompressor(level=3, dict_data=dd, compression_params=z.ZstdCompressionParameters.from_level(3, window_log=27))
        dl = len(cx.compress(b))
        if dl < solo: total += dl; n_delta += 1; 
        else: total += solo
    else: total += solo
    for h in s: inv.setdefault(h, []).append(f)
rep("delta_depth1_vs_similar_base_dict112k", total, {"delta_files": n_delta})
json.dump(res, open(sys.argv[2], "w"), indent=1)
