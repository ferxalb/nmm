#!/usr/bin/env python3
"""Build a deterministic offline Rust source corpus from ~/.cargo/registry/src/."""
import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True, help="Destination corpus directory")
    ap.add_argument("--max-bytes", type=int, default=20 * 1024 * 1024)
    ap.add_argument("--src", default=os.path.expanduser("~/.cargo/registry/src"))
    args = ap.parse_args()

    out = Path(args.out)
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)

    src_root = Path(args.src)
    candidates = []
    for p in sorted(src_root.rglob("*")):
        if p.is_file() and p.suffix in {".rs", ".md", ".toml"}:
            try:
                sz = p.stat().st_size
            except OSError:
                continue
            if 64 <= sz <= 256 * 1024:
                rel = p.relative_to(src_root)
                candidates.append((str(rel), p, sz))
    candidates.sort(key=lambda x: x[0])

    total = 0
    count = 0
    h = hashlib.sha256()
    for rel, p, sz in candidates:
        if total + sz > args.max_bytes:
            break
        # Strip index directory name (index.crates.io-*) so keys are crate/path.
        parts = Path(rel).parts
        short_rel = Path(*parts[1:]) if len(parts) > 1 else Path(rel)
        dst = out / short_rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        data = p.read_bytes()
        dst.write_bytes(data)
        h.update(str(short_rel).encode())
        h.update(b"\0")
        h.update(hashlib.sha256(data).digest())
        total += len(data)
        count += 1

    meta = {
        "files": count,
        "total_bytes": total,
        "manifest_sha256": h.hexdigest(),
        "out": str(out),
    }
    print(json.dumps(meta, indent=2))


if __name__ == "__main__":
    main()
