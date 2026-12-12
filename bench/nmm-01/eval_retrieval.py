#!/usr/bin/env python3
"""Stratified retrieval precision & evidence-coverage benchmark (Workstream D).

Evaluates default canonical retrieval vs opt-in `--max-per-key` (`1`, `2`) across
5 query strata:
  1. single_session: single needle in one session
  2. multi_session_crowded: 3 target sessions + 1 noisy verbose session that repeats
     query keywords across many fragments (tests crowding & evidence coverage)
  3. repeated_fragment: byte-identical fragment repeated across sessions (tests
     dedup + `also_in` + citation accuracy)
  4. temporal_update: a preference/fact updated across v1 -> v2 (tests latest vs
     historical snapshot/version freshness)
  5. abstention: queries with zero true supporting sessions (tests false-positive rate)

Checks Recall@k (any-session & all-session), Precision@k, unique-session coverage at
budgets 512 / 1024 / 2048 / 4096 tokens, and verifies 100% byte-exact citations via
`nmm get --range`.
"""
import argparse
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path


def run_nmm(binary, store, args, stdin=None):
    env = dict(os.environ)
    env["NMM_STORE"] = str(store)
    p = subprocess.run([binary] + args, env=env, input=stdin, capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"nmm {args} failed: {p.stderr}")
    return p.stdout


def build_corpus(binary, store):
    run_nmm(binary, store, ["init"])
    corpus_dir = store.parent / "docs"
    corpus_dir.mkdir(parents=True, exist_ok=True)

    # 1. Background distractor sessions (40 sessions)
    for i in range(40):
        body = "\n".join(
            f"turn {t}: discussing sprint backlog deployment metrics latency cache server_{i}"
            for t in range(30)
        )
        (corpus_dir / f"bg_{i:02d}.txt").write_text(body + "\n")

    # 2. Single-session facts (10 sessions)
    single_qs = []
    for i in range(10):
        tok = f"zephyr{i:02d}"
        key = f"single_{i:02d}.txt"
        body = "\n".join(
            [f"log line {j} routine status check nominal" for j in range(15)]
            + [f"user note: primary observatory telescope codename is {tok} located at ridge_{i}"]
            + [f"log line {j} closing session" for j in range(15)]
        )
        (corpus_dir / key).write_text(body + "\n")
        single_qs.append({"stratum": "single_session", "q": f"observatory telescope {tok}", "targets": {key}})

    # 3. Multi-session crowded queries (10 topics: 1 verbose noisy session with 18 matching
    #    fragments + 3 distinct sessions holding distinct required evidence pieces)
    multi_qs = []
    for i in range(10):
        topic = f"aurora_topic_{i:02d}"
        # Verbose session with 18 large paragraphs (~700 bytes each -> ~18 separate fragments)
        paras = []
        for p in range(18):
            filler = " ".join(f"pad_{i}_{p}_{w}" for w in range(95))
            paras.append(f"summary {topic} overview planning notes section {p}: {filler}\n")
        noisy_key = f"multi_{i:02d}_noisy.txt"
        (corpus_dir / noisy_key).write_text("\n".join(paras))
        targets = set()
        for e in range(3):
            k = f"multi_{i:02d}_ev_{e}.txt"
            targets.add(k)
            (corpus_dir / k).write_text(
                f"evidence {e} for {topic}: confirmed milestone detail_{e} budget_{100 + e}\n"
            )
        multi_qs.append({
            "stratum": "multi_session_crowded",
            "q": f"{topic} planning evidence",
            "targets": targets,
            "noisy": noisy_key,
        })

    # 4. Repeated identical fragments across 4 sessions (5 topics)
    rep_qs = []
    for i in range(5):
        shared = f"canonical policy clause omega_{i:02d}: retention window is 90 days immutable\n" * 6
        targets = set()
        for s in range(4):
            k = f"rep_{i:02d}_s{s}.txt"
            targets.add(k)
            (corpus_dir / k).write_text(shared)
        rep_qs.append({"stratum": "repeated_fragment", "q": f"policy clause omega_{i:02d}", "targets": targets})

    # Put initial corpus
    for p in sorted(corpus_dir.iterdir()):
        run_nmm(binary, store, ["put", "--no-index", "--key", p.name, "mem", str(p)])

    # 5. Temporal / versioned updates (8 keys: v1 written, then overwritten with v2)
    update_qs = []
    for i in range(8):
        k = f"pref_{i:02d}.txt"
        v1 = f"user preference key_{i:02d}: favorite beverage is espresso_old_{i}\n"
        v2 = f"user preference key_{i:02d}: favorite beverage is matcha_new_{i}\n"
        p = corpus_dir / k
        p.write_text(v1)
        run_nmm(binary, store, ["put", "--no-index", "--key", k, "mem", str(p)])
        p.write_text(v2)
        run_nmm(binary, store, ["put", "--no-index", "--key", k, "mem", str(p)])
        update_qs.append({
            "stratum": "temporal_update",
            "q": f"favorite beverage key_{i:02d}",
            "targets": {k},
            "must_contain": f"matcha_new_{i}",
            "must_not_contain": f"espresso_old_{i}",
        })

    # 6. Abstention queries (5 queries with no matching terms)
    abstain_qs = [
        {"stratum": "abstention", "q": f"nonexistent_xenon_quark_{i}", "targets": set()}
        for i in range(5)
    ]

    run_nmm(binary, store, ["index"])
    return single_qs + multi_qs + rep_qs + update_qs + abstain_qs


def verify_citations(binary, store, hits):
    checked = 0
    for h in hits:
        if h.get("text") is None:
            continue
        rng = f"{h['offset']}-{h['offset'] + h['len']}"
        raw = run_nmm(binary, store, ["get", "mem", h["key"], "--version", str(h["version"]), "--range", rng])
        assert raw == h["text"], f"citation mismatch for {h['key']} v{h['version']} {rng}"
        checked += 1
    return checked


def evaluate(binary, store, queries, k, budget_tokens, max_per_key):
    by_stratum = {}
    citations_checked = 0
    for item in queries:
        args = ["search", "mem", item["q"], "-k", str(k), "--no-refresh", "--json"]
        if budget_tokens:
            args += ["--budget-tokens", str(budget_tokens)]
        if max_per_key:
            args += ["--max-per-key", str(max_per_key)]
        res = json.loads(run_nmm(binary, store, args))
        hits = res["hits"]
        citations_checked += verify_citations(binary, store, hits)

        st = item["stratum"]
        rec = by_stratum.setdefault(st, {
            "n": 0, "recall_any": 0.0, "recall_all": 0.0, "precision": 0.0,
            "fresh_ok": 0, "abstain_ok": 0, "also_in_sum": 0, "unique_keys_sum": 0,
        })
        rec["n"] += 1
        hit_keys = [h["key"] for h in hits]
        hit_set = set(hit_keys)
        rec["unique_keys_sum"] += len(hit_set)
        targets = item["targets"]
        if st == "abstention":
            if len(hits) == 0:
                rec["abstain_ok"] += 1
        else:
            found = hit_set & targets
            rec["recall_any"] += 1.0 if found else 0.0
            rec["recall_all"] += len(found) / len(targets)
            rec["precision"] += (sum(1 for hk in hit_keys if hk in targets) / len(hit_keys)) if hit_keys else 0.0
            if st == "temporal_update":
                joined = "\n".join(h.get("text", "") for h in hits)
                if item["must_contain"] in joined and item["must_not_contain"] not in joined:
                    rec["fresh_ok"] += 1
            if st == "repeated_fragment" and hits:
                rec["also_in_sum"] += hits[0]["also_in"]

    summary = {}
    for st, r in by_stratum.items():
        n = r["n"]
        summary[st] = {
            "n": n,
            "recall_any": round(r["recall_any"] / n, 4),
            "recall_all": round(r["recall_all"] / n, 4),
            "precision_at_k": round(r["precision"] / n, 4),
            "avg_unique_keys": round(r["unique_keys_sum"] / n, 2),
        }
        if st == "temporal_update":
            summary[st]["fresh_rate"] = round(r["fresh_ok"] / n, 4)
        if st == "abstention":
            summary[st]["abstain_exact_zero_rate"] = round(r["abstain_ok"] / n, 4)
        if st == "repeated_fragment":
            summary[st]["avg_also_in"] = round(r["also_in_sum"] / n, 2)
    return {"citations_verified": citations_checked, "strata": summary}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="nmm-ret-")
    try:
        store = Path(tmp) / "store"
        queries = build_corpus(args.bin, store)
        report = {"binary": args.bin, "total_queries": len(queries), "runs": {}}
        for budget in [512, 1024, 2048, 4096]:
            for cap in [None, 1, 2]:
                label = f"budget_{budget}_cap_{cap or 'none'}"
                report["runs"][label] = evaluate(args.bin, store, queries, k=10, budget_tokens=budget, max_per_key=cap)
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, indent=2) + "\n")
        print(f"wrote retrieval report to {out}")
        for budget in [512, 1024, 2048, 4096]:
            d = report["runs"][f"budget_{budget}_cap_none"]["strata"]["multi_session_crowded"]
            c1 = report["runs"][f"budget_{budget}_cap_1"]["strata"]["multi_session_crowded"]
            c2 = report["runs"][f"budget_{budget}_cap_2"]["strata"]["multi_session_crowded"]
            print(
                f"budget={budget:4d} multi_session_crowded: "
                f"default recall_all={d['recall_all']:.2f} prec={d['precision_at_k']:.2f} | "
                f"cap=1 recall_all={c1['recall_all']:.2f} prec={c1['precision_at_k']:.2f} | "
                f"cap=2 recall_all={c2['recall_all']:.2f} prec={c2['precision_at_k']:.2f}"
            )
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
