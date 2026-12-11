#!/usr/bin/env python3
"""Content manifest for a benchmark corpus directory (Phase 1.2 lineage tool).

Definition (stable, documented): manifest_sha256 = SHA-256 over the UTF-8 lines
"<relpath>\t<size>\t<sha256(file)>\n", sorted by relpath (bytewise). Symlinks are rejected.
Usage: dataset_manifest.py DIR [--write MANIFEST.tsv]  -> prints JSON {files, bytes, manifest_sha256}
"""
import hashlib, json, os, sys

def main():
    root = sys.argv[1]
    out = sys.argv[sys.argv.index("--write") + 1] if "--write" in sys.argv else None
    rows = []
    for d, _, fs in os.walk(root):
        for f in fs:
            p = os.path.join(d, f)
            if os.path.islink(p):
                raise SystemExit(f"symlink rejected: {p}")
            h = hashlib.sha256()
            with open(p, "rb") as fh:
                for b in iter(lambda: fh.read(1 << 20), b""):
                    h.update(b)
            rows.append((os.path.relpath(p, root).encode(), os.path.getsize(p), h.hexdigest()))
    rows.sort()
    m = hashlib.sha256()
    lines = []
    for rel, sz, hx in rows:
        line = rel + b"\t" + str(sz).encode() + b"\t" + hx.encode() + b"\n"
        m.update(line)
        lines.append(line)
    if out:
        with open(out, "wb") as fh:
            fh.writelines(lines)
    print(json.dumps({"dir": root, "files": len(rows), "bytes": sum(r[1] for r in rows), "manifest_sha256": m.hexdigest()}))

if __name__ == "__main__":
    main()
