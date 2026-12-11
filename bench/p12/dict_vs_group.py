#!/usr/bin/env python3
"""Workstream B experiment (Phase 1.2): trained zstd dictionaries vs grouped frames.

Frozen hypothesis H-B1: per-chunk zstd-9 + a namespace dictionary trained on a *tuning* corpus
reaches >= 80% of the grouped-4MiB ratio on *held-out* corpora, while a random access decodes only
one chunk (<= 64 KiB) instead of a grouped frame prefix (avg ~2 MiB).

Method: files are cut into 64 KiB pieces (trajectory files average ~65 KB, so mostly 1 chunk);
for each corpus a deterministic sample of directories is taken (whole directories, sorted, so
grouping sees the same neighbours NMM's directory-keyed grouping sees). Per configuration we report
compressed bytes (payload only; + dictionary size amortized once per namespace), ratio, and the
mean decoded bytes needed to read one random 1 KiB fragment (decode amplification).
Usage: dict_vs_group.py --tune DIR --eval name=DIR [...] --out OUT.json
"""
import argparse, json, os, random, statistics, time
import zstandard as zstd

CH = 64 << 10


def load_dirs(root, max_bytes, seed):
    dirs = sorted(d for d in os.listdir(root) if os.path.isdir(os.path.join(root, d)))
    random.Random(seed).shuffle(dirs)
    out, tot = [], 0
    for d in dirs:
        fs = sorted(os.listdir(os.path.join(root, d)))
        files = []
        for f in fs:
            b = open(os.path.join(root, d, f), "rb").read()
            files.append(b)
            tot += len(b)
        out.append((d, files))
        if tot >= max_bytes:
            break
    return out, tot


def chunks_of(files):
    for b in files:
        for i in range(0, len(b), CH):
            yield b[i:i + CH]


def grouped(dirs, level, gbytes):
    c = zstd.ZstdCompressor(level=level)
    total, amp, n = 0, 0, 0
    for _, files in dirs:
        cur = []
        size = 0
        groups = []
        for ch in chunks_of(files):
            if cur and size + len(ch) > gbytes:
                groups.append(cur); cur = []; size = 0
            cur.append(ch); size += len(ch)
        if cur:
            groups.append(cur)
        for g in groups:
            blob = b"".join(g)
            z = c.compress(blob)
            total += min(len(z), len(blob))
            # random 1 KiB fragment inside the group: prefix decode up to its end (uniform position)
            amp += len(blob) / 2 * len(blob)  # expected prefix bytes, weighted by bytes
            n += len(blob)
    return total, amp / max(n, 1)


def per_chunk(dirs, level, d=None):
    c = zstd.ZstdCompressor(level=level, dict_data=d) if d else zstd.ZstdCompressor(level=level)
    total, amp, n = 0, 0, 0
    for _, files in dirs:
        for ch in chunks_of(files):
            z = c.compress(ch)
            total += min(len(z), len(ch))
            amp += len(ch) / 2 * len(ch)
            n += len(ch)
    return total, amp / max(n, 1)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tune", required=True)
    ap.add_argument("--eval", action="append", required=True)
    ap.add_argument("--sample-mb", type=int, default=120)
    ap.add_argument("--level", type=int, default=9)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    tune, tb = load_dirs(a.tune, 200 << 20, 11)
    samples = [ch for _, fs in tune for ch in chunks_of(fs)]
    random.Random(5).shuffle(samples)
    dicts = {}
    for ds in (112 << 10, 1 << 20, 4 << 20):
        t = time.time()
        dicts[ds] = zstd.train_dictionary(ds, samples[:20000], level=a.level, threads=-1)
        print(f"trained dict {ds} in {time.time()-t:.1f}s on {min(len(samples),20000)} tuning chunks ({tb>>20} MiB tuning)", flush=True)
    res = {"hypothesis": "H-B1", "tune": a.tune, "tune_bytes": tb, "level": a.level, "eval": {}}
    for spec in a.eval:
        name, root = spec.split("=", 1)
        dirs, raw = load_dirs(root, a.sample_mb << 20, 23)
        r = {"raw_bytes": raw, "dirs": len(dirs), "files": sum(len(f) for _, f in dirs)}
        for g in (256 << 10, 1 << 20, 4 << 20):
            z, amp = grouped(dirs, a.level, g)
            r[f"grouped_{g >> 10}k"] = {"bytes": z, "ratio": raw / z, "mean_decode_bytes_per_random_fragment": amp}
        z, amp = per_chunk(dirs, a.level)
        r["per_chunk_nodict"] = {"bytes": z, "ratio": raw / z, "mean_decode_bytes_per_random_fragment": amp}
        for ds, d in dicts.items():
            z, amp = per_chunk(dirs, a.level, d)
            dz = len(d.as_bytes())
            r[f"per_chunk_dict_{ds >> 10}k"] = {"bytes": z, "dict_bytes": dz, "ratio_excl_dict": raw / z, "ratio_incl_dict": raw / (z + dz),
                                               "mean_decode_bytes_per_random_fragment": amp}
        g4 = r["grouped_4096k"]["ratio"]
        best = max((k for k in r if k.startswith("per_chunk_dict")), key=lambda k: r[k]["ratio_incl_dict"])
        r["verdict"] = {"best_dict": best, "fraction_of_grouped_4m": r[best]["ratio_incl_dict"] / g4, "accept_H_B1": r[best]["ratio_incl_dict"] >= 0.8 * g4}
        res["eval"][name] = r
        print(name, json.dumps({k: (round(v["ratio"] if "ratio" in v else v.get("ratio_incl_dict", 0), 2) if isinstance(v, dict) and k != "verdict" else v) for k, v in r.items()}), flush=True)
    json.dump(res, open(a.out, "w"), indent=1)


if __name__ == "__main__":
    main()
