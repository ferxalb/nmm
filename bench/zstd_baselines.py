#!/usr/bin/env python3
"""Reference zstd baselines over a directory (sorted file order): whole-stream (long window), per-file, seekable-style grouped frames."""
import sys, os, time, json, zstandard as z
root = sys.argv[1]; files = sorted(os.path.join(d, f) for d, _, fs in os.walk(root) for f in fs)
logical = sum(os.path.getsize(f) for f in files); res = {"input": root, "files": len(files), "logical": logical}
def stream(level, wlog, key):
    t = time.time(); c = z.ZstdCompressor(compression_params=z.ZstdCompressionParameters.from_level(level, window_log=wlog, enable_ldm=True, threads=4)); n = 0
    co = c.compressobj(); n = 0
    for f in files: n += len(co.compress(open(f, "rb").read()))
    n += len(co.flush()); res[key] = {"bytes": n, "ratio": logical / n, "s": time.time() - t}
stream(3, 27, "whole_stream_zstd3_long27"); stream(19, 27, "whole_stream_zstd19_long27")
t = time.time(); n = 0; c = z.ZstdCompressor(level=3)
for f in files: n += len(c.compress(open(f, "rb").read()))
res["per_file_zstd3"] = {"bytes": n, "ratio": logical / n, "s": time.time() - t}
for g in (16, 64, 256):  # seekable-style: independent frames over groups of g files (random access = 1 group)
    t = time.time(); n = 0; c = z.ZstdCompressor(level=3); buf = b""; k = 0
    for f in files:
        buf += open(f, "rb").read(); k += 1
        if k == g: n += len(c.compress(buf)); buf = b""; k = 0
    if buf: n += len(c.compress(buf))
    res[f"grouped_{g}files_zstd3"] = {"bytes": n, "ratio": logical / n, "s": time.time() - t}
print(json.dumps(res, indent=1))
