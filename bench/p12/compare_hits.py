#!/usr/bin/env python3
"""Hit-for-hit comparison of two http_search.py outputs (same store, same seed).
Reports, per namespace and mode, queries whose hit lists differ in any field
(key, version, offset, len, score, text sha256, also_in, ref). Exit 1 on any difference."""
import gzip, json, sys
load = lambda p: json.load(gzip.open(p) if p.endswith(".gz") else open(p))
a, b = load(sys.argv[1]), load(sys.argv[2])
bad = 0
rep = {}
for ns in a["ns"]:
    for mode in ("refs_only", "text"):
        ha, hb = a["ns"][ns][mode]["hits"], b["ns"][ns][mode]["hits"]
        assert a["ns"][ns]["queries"] == b["ns"][ns]["queries"], "different query sets"
        diff = [i for i, (x, y) in enumerate(zip(ha, hb)) if x != y]
        rep[f"{ns}/{mode}"] = {"queries": len(ha), "identical": len(ha) - len(diff), "differing": diff[:10]}
        bad += len(diff)
        if diff:
            i = diff[0]
            print(f"{ns}/{mode} q{i} {a['ns'][ns]['queries'][i]!r}\n  A {ha[i]}\n  B {hb[i]}", file=sys.stderr)
print(json.dumps({"a": a["bin_sha256"], "b": b["bin_sha256"], "total_differing": bad, "detail": rep}, indent=1))
sys.exit(1 if bad else 0)
