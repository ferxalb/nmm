#!/usr/bin/env python3
"""
Phase 1.1 Trajectory Compression Research (Workstream B).
Evaluates lossless, byte-exact trajectory compression techniques on:
  1. Real SWE-agent trajectories (nebius/SWE-agent-trajectories)
  2. Independent held-out real SWE-smith trajectories (SWE-bench/SWE-smith-trajectories)

Tests:
  - Per-file zstd-3 (baseline)
  - Grouped frames 4 MiB zstd-3 / zstd-9 / zstd-9+LDM (Phase 1 baseline + LDM)
  - Grouped frames 16 MiB zstd-9+LDM
  - Bounded depth-1 delta (zstd raw-prefix dict against sibling base in same task group)
  - Reversible event/line-level deduplication + grouped zstd-9 frames (with exact reconstruction verification)
  - Whole-stream zstd-19+LDM (non-random-access reference ceiling)

Outputs JSON to stdout or --out.
"""
import argparse, hashlib, json, os, struct, time
import zstandard as z


def load_files(root, max_bytes=None):
    files = sorted(
        os.path.join(d, f)
        for d, _, fs in os.walk(root)
        for f in sorted(fs)
    )
    items = []
    total = 0
    for p in files:
        b = open(p, "rb").read()
        rel = os.path.relpath(p, root)
        d = os.path.dirname(rel)
        items.append((rel, d, b))
        total += len(b)
        if max_bytes and total >= max_bytes:
            break
    return items, total


def bench_grouped(items, group_bytes, level, ldm=False):
    t0 = time.perf_counter()
    params = z.ZstdCompressionParameters.from_level(
        level,
        window_log=24 if group_bytes >= (8 << 20) else 22,
        enable_ldm=ldm,
    ) if ldm else None
    c = z.ZstdCompressor(compression_params=params) if params else z.ZstdCompressor(level=level)
    cur = bytearray()
    cur_dir = None
    out_bytes = 0
    frames = 0
    for _, d, b in items:
        if cur and (d != cur_dir or len(cur) + len(b) > group_bytes):
            out_bytes += len(c.compress(bytes(cur)))
            frames += 1
            cur.clear()
        cur_dir = d
        cur.extend(b)
    if cur:
        out_bytes += len(c.compress(bytes(cur)))
        frames += 1
    dt = time.perf_counter() - t0
    return out_bytes, frames, dt


def bench_line_dedup_grouped(items, group_bytes, level, ldm=False, verify_sample=100):
    """
    Reversible event/line-level deduplication:
    Split each file on b'\\n' (preserving exact trailing newline/non-newline).
    Unique lines are content-addressed by 16-byte blake2b; packed into grouped zstd frames
    (by first-seen task directory, <= group_bytes).
    Each file is represented as a varint/u32 recipe of line IDs, compressed per-group.
    Total physical bytes = compressed unique-line frames + compressed recipes + 48B/unique-line metadata model
    (or 8B/unique-line if stored in a compact line table per group/store).
    """
    t0 = time.perf_counter()
    line_to_id = {}
    unique_lines = []  # (dir, bytes)
    recipes = []  # (dir, list[int])
    total_lines = 0

    for _, d, b in items:
        # splitlines(keepends=True) is 100% lossless and byte-exact for any bytes
        lines = b.splitlines(keepends=True)
        rec = []
        for ln in lines:
            total_lines += 1
            lid = line_to_id.get(ln)
            if lid is None:
                lid = len(unique_lines)
                line_to_id[ln] = lid
                unique_lines.append((d, ln))
            rec.append(lid)
        recipes.append((d, rec))

    # Verify byte-exact reconstruction on sample
    for idx in range(min(verify_sample, len(items))):
        rebuilt = b"".join(unique_lines[lid][1] for lid in recipes[idx][1])
        assert rebuilt == items[idx][2], f"reconstruction mismatch at {idx}"

    # Compress unique lines in grouped frames (by directory, <= group_bytes)
    params = z.ZstdCompressionParameters.from_level(
        level, window_log=24 if group_bytes >= (8 << 20) else 22, enable_ldm=ldm
    ) if ldm else None
    c = z.ZstdCompressor(compression_params=params) if params else z.ZstdCompressor(level=level)

    cur = bytearray()
    cur_dir = None
    data_bytes = 0
    frames = 0
    for d, ln in unique_lines:
        if cur and (d != cur_dir or len(cur) + len(ln) > group_bytes):
            data_bytes += len(c.compress(bytes(cur)))
            frames += 1
            cur.clear()
        cur_dir = d
        cur.extend(ln)
    if cur:
        data_bytes += len(c.compress(bytes(cur)))
        frames += 1

    # Compress recipes (4-byte u32 line IDs + length header per file, grouped by dir)
    rec_bytes = 0
    cur_rec = bytearray()
    cur_dir = None
    c3 = z.ZstdCompressor(level=level)
    for d, rec in recipes:
        packed = struct.pack(f"<I{len(rec)}I", len(rec), *rec)
        if cur_rec and (d != cur_dir or len(cur_rec) + len(packed) > group_bytes):
            rec_bytes += len(c3.compress(bytes(cur_rec)))
            cur_rec.clear()
        cur_dir = d
        cur_rec.extend(packed)
    if cur_rec:
        rec_bytes += len(c3.compress(bytes(cur_rec)))

    # Compact line-index table: (frame_id u32, inner_off u32, len u32) = 12 bytes/unique line (compressed)
    # Conservatively count raw 12 B * len(unique_lines) uncompressed or zstd-compressed
    idx_raw = len(unique_lines) * 12
    dt = time.perf_counter() - t0
    unique_raw = sum(len(ln) for _, ln in unique_lines)
    total_phys = data_bytes + rec_bytes + idx_raw
    return {
        "total_bytes": total_phys,
        "data_frame_bytes": data_bytes,
        "recipe_bytes": rec_bytes,
        "index_table_bytes": idx_raw,
        "unique_lines": len(unique_lines),
        "total_lines": total_lines,
        "line_dedup_ratio": round(sum(len(b) for _, _, b in items) / max(1, unique_raw), 2),
        "frames": frames,
        "elapsed_s": round(dt, 2),
    }


def bench_delta_depth1(items, level=9):
    """Bounded depth-1 delta: first file in each task directory is base; rest use base as zstd raw prefix dict."""
    t0 = time.perf_counter()
    c_base = z.ZstdCompressor(level=level)
    bases = {}
    out_bytes = 0
    deltas = 0
    for _, d, b in items:
        if d not in bases:
            out_bytes += len(c_base.compress(b))
            bases[d] = b
        else:
            base = bases[d]
            dd = z.ZstdCompressionDict(base[: (4 << 20)], dict_type=z.DICT_TYPE_RAWCONTENT)
            cd = z.ZstdCompressor(
                dict_data=dd,
                compression_params=z.ZstdCompressionParameters.from_level(level, window_log=23),
            )
            dl = len(cd.compress(b))
            solo = len(c_base.compress(b))
            if dl < solo:
                out_bytes += dl
                deltas += 1
            else:
                out_bytes += solo
    dt = time.perf_counter() - t0
    return out_bytes, deltas, dt


def bench_whole_stream(items, level=19):
    t0 = time.perf_counter()
    c = z.ZstdCompressor(
        compression_params=z.ZstdCompressionParameters.from_level(
            level, window_log=27, enable_ldm=True, threads=2
        )
    )
    co = c.compressobj()
    n = 0
    for _, _, b in items:
        n += len(co.compress(b))
    n += len(co.flush())
    return n, time.perf_counter() - t0


def run_corpus(name, root, max_bytes=None):
    items, logical = load_files(root, max_bytes=max_bytes)
    dirs = len({d for _, d, _ in items})
    print(f"\n=== {name}: {len(items)} files, {dirs} groups, {logical/1e6:.1f} MB ===", flush=True)
    res = {"corpus": name, "files": len(items), "groups": dirs, "logical_bytes": logical, "methods": {}}

    def rec(k, b, dt, extra=None):
        entry = {
            "bytes": b,
            "ratio": round(logical / max(1, b), 2),
            "MBps": round(logical / max(1e-6, dt) / 1e6, 1),
            "elapsed_s": round(dt, 2),
            **(extra or {}),
        }
        res["methods"][k] = entry
        print(f"  {k:36s}: {entry['ratio']:6.2f}x  ({b/1e6:6.2f} MB, {entry['MBps']:6.1f} MB/s)", flush=True)

    # 1. per-file zstd-3
    t0 = time.perf_counter()
    c3 = z.ZstdCompressor(level=3)
    n = sum(len(c3.compress(b)) for _, _, b in items)
    rec("per_file_zstd3", n, time.perf_counter() - t0, {"random_access": "1 file"})

    # 2. grouped 4m zstd-3, zstd-9, zstd-9+ldm, 16m zstd-9+ldm
    for label, gb, lvl, ldm in [
        ("grouped_4m_zstd3", 4 << 20, 3, False),
        ("grouped_4m_zstd9", 4 << 20, 9, False),
        ("grouped_4m_zstd9_ldm", 4 << 20, 9, True),
        ("grouped_16m_zstd9_ldm", 16 << 20, 9, True),
    ]:
        b, fr, dt = bench_grouped(items, gb, lvl, ldm=ldm)
        rec(label, b, dt, {"frames": fr, "random_access": f"<={gb>>20} MiB frame"})

    # 3. bounded depth-1 delta (sibling base)
    b, nd, dt = bench_delta_depth1(items, level=9)
    rec("delta_depth1_sibling_zstd9", b, dt, {"delta_files": nd, "random_access": "2 files (base+delta)"})

    # 4. reversible event/line-level dedup + grouped frames
    for label, gb, lvl, ldm in [
        ("event_dedup_grouped_4m_zstd3", 4 << 20, 3, False),
        ("event_dedup_grouped_4m_zstd9", 4 << 20, 9, False),
        ("event_dedup_grouped_4m_zstd9_ldm", 4 << 20, 9, True),
        ("event_dedup_grouped_16m_zstd9_ldm", 16 << 20, 9, True),
    ]:
        info = bench_line_dedup_grouped(items, gb, lvl, ldm=ldm)
        rec(label, info["total_bytes"], info["elapsed_s"], {k: v for k, v in info.items() if k not in ("total_bytes", "elapsed_s")})

    # 5. whole-stream zstd-3+ldm and zstd-9+ldm references (non-random-access)
    for lvl in (3, 9):
        b, dt = bench_whole_stream(items, level=lvl)
        rec(f"whole_stream_zstd{lvl}_ldm", b, dt, {"random_access": "none"})
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--swe-agent", required=True)
    ap.add_argument("--swe-smith", default=None)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    out = {"swe_agent": run_corpus("nebius/SWE-agent-trajectories", args.swe_agent)}
    if args.swe_smith and os.path.isdir(args.swe_smith):
        out["swe_smith"] = run_corpus("SWE-bench/SWE-smith-trajectories", args.swe_smith)
    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    json.dump(out, open(args.out, "w"), indent=2)
    print(f"\nSaved {args.out}")


if __name__ == "__main__":
    main()
