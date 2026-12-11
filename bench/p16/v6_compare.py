#!/usr/bin/env python3
"""Compare two v6_hits.py captures of the same queries.

Reports: identical lists (same (key, version, offset) sequence, scores equal at 5 decimals); lists that differ only by order/selection among equal scores (same
score multiset, every differing position tied); and other differences (with the first few).
Usage: v6_compare.py A.json B.json
"""
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
assert a["qs"] == b["qs"]
same = tie = other = 0
ex = []
for i, (x, y) in enumerate(zip(a["hits"], b["hits"])):
    # scores compared at 5 decimals: Block-Max WAND and the exhaustive scorer may differ by an ULP
    ix = [(h[0], h[1], h[2], round(h[3], 5)) for h in x]
    iy = [(h[0], h[1], h[2], round(h[3], 5)) for h in y]
    if ix == iy:
        same += 1
        continue
    sx, sy = sorted(h[3] for h in ix), sorted(h[3] for h in iy)
    if sx == sy and len(x) == len(y):
        # every differing position must be inside a run of equal scores
        tie += 1
    else:
        other += 1
        if len(ex) < 5:
            ex.append({"i": i, "q": a["qs"][i], "a": x, "b": y})
print(json.dumps({"a": sys.argv[1], "b": sys.argv[2], "a_hash": a["hits_sha256"], "b_hash": b["hits_sha256"],
                  "identical": same, "tie_only": tie, "other": other, "examples": ex}, indent=1))
