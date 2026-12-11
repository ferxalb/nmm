#!/usr/bin/env python3
"""Compare two v6_hits.py captures of the same queries.

Reports: identical lists (same (key, version, offset) sequence, scores equal within a relative 1e-6); lists that differ only by order/selection among equal scores (same
score multiset, every differing position tied); and other differences (with the first few).
Usage: v6_compare.py A.json B.json
"""
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
assert a["qs"] == b["qs"]
same = tie = other = 0
ex = []
for i, (x, y) in enumerate(zip(a["hits"], b["hits"])):
    # Scores are equal within a relative 1e-6: Block-Max WAND and the exhaustive scorer may differ
    # by an ULP (rounding to a fixed number of decimals would split values across a boundary).
    eq = lambda u, v: abs(u - v) <= 1e-6 * max(abs(u), abs(v), 1e-30)
    if len(x) == len(y) and all(p[:3] == q[:3] and eq(p[3], q[3]) for p, q in zip(x, y)):
        same += 1
        continue
    sx, sy = sorted(h[3] for h in x), sorted(h[3] for h in y)
    if len(x) == len(y) and all(eq(u, v) for u, v in zip(sx, sy)):
        # every differing position must be inside a run of equal scores
        tie += 1
    else:
        other += 1
        if len(ex) < 5:
            ex.append({"i": i, "q": a["qs"][i], "a": x, "b": y})
print(json.dumps({"a": sys.argv[1], "b": sys.argv[2], "a_hash": a["hits_sha256"], "b_hash": b["hits_sha256"],
                  "identical": same, "tie_only": tie, "other": other, "examples": ex}, indent=1))
