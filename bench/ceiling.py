#!/usr/bin/env python3
"""Upper bound probes on real trajectories: per-instance groups with strongest codecs (xz -9e, zstd-22 ultra, long window)."""
import os, sys, lzma, json, zstandard as z
from concurrent.futures import ProcessPoolExecutor
R = sys.argv[1]
def job(d):
    b = b"".join(open(os.path.join(R, d, f), "rb").read() for f in sorted(os.listdir(os.path.join(R, d))))
    zz = len(z.ZstdCompressor(compression_params=z.ZstdCompressionParameters.from_level(22, window_log=27, enable_ldm=True)).compress(b))
    xz = len(lzma.compress(b, preset=9 | lzma.PRESET_EXTREME))
    return len(b), zz, xz
if __name__ == "__main__":
    ds = sorted(os.listdir(R))
    with ProcessPoolExecutor(4) as ex: r = list(ex.map(job, ds))
    L = sum(x[0] for x in r); out = {"logical": L, "per_instance_group_zstd22_long27": L / sum(x[1] for x in r), "per_instance_group_xz9e": L / sum(x[2] for x in r)}
    print(json.dumps(out, indent=1))
