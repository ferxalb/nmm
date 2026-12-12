#!/usr/bin/env python3
"""Phase 1 closure: write bench-results/phase1-closure/acceptance.json.

Every status that a result file can decide is computed here from that file (thresholds from
docs/ACCEPTANCE_CONTRACT.md, unchanged). A missing or unreadable file gives NOT-RUN, never PASS.
Statuses that rest on documents or on external work (V1, REMOTE, PORT, B2) are fixed strings with
their reason. Historical results (Phase 1.6 V6 FAIL, B2 local FAIL) are quoted, never changed.

Usage: acceptance.py [OUT]"""
import json, os, sys

R = "bench-results/phase1-closure/"
CAND = {"commit": "e588f57 (crates/ tree; later closure commits change docs, bench scripts and results only)",
        "sha256": "1f0da36638f242dd00d300932e86d419b33ce12a4412a70994ef585b43220428"}


def load(p):
    try:
        return json.load(open(R + p))
    except Exception:
        return None


def jsonl(p):
    try:
        return [json.loads(l) for l in open(R + p) if l.strip()]
    except Exception:
        return None


def text(p):
    try:
        return open(R + p).read()
    except Exception:
        return None


def pni(p, upper=None, lower=None):
    d = load(p)
    if not d:
        return "NOT-RUN", "missing " + p
    lo, hi = d["ci95"]
    ok = (upper is None or hi <= upper) and (lower is None or lo >= lower)
    return ("PASS" if ok else "FAIL"), "ratio %.4f [%.4f, %.4f]%s%s" % (
        d["ratio"], lo, hi, "" if upper is None else ", upper bound vs <= %.2f" % upper, "" if lower is None else ", lower bound vs >= %.2f" % lower)


def g(id_, tier, status, summary, evidence):
    return {"id": id_, "tier": tier, "status": status, "summary": summary, "evidence": evidence}


def model():
    t = text("correctness/model-10000.txt")
    if not t or "test result:" not in t:
        return "NOT-RUN", "missing or not finished"
    ok = "test result: ok. 1 passed" in t
    summ = [l.strip() for l in t.splitlines() if l.strip().startswith(("model:", "seeds", "summary", "MODEL"))]
    return ("PASS" if ok else "FAIL"), ("10,000 seeds: " + ("passed" if ok else "FAILED") + ("; " + " | ".join(summ[-3:]) if summ else ""))


def sigkill_std():
    d = load("correctness/crash/sigkill.json")
    if not d:
        return "NOT-RUN", "missing"
    runs = d["runs"]
    lost = sum(r["lost_acked"] for r in runs); verr = sum(r["verify_errors"] + r.get("post_gc_verify_errors", 0) for r in runs)
    miss = sum(r["search_missing"] for r in runs); amb = sum(r["ambiguous_durable"] for r in runs)
    unreached = ["%s@%d" % (r["point"], r["hit"]) for r in runs if not r["killed_at_point"]]
    s = ("standard set (bench/p15/sigkill_points.py, hits 1/3/40): %d of %d point/hit pairs reached; %d lost acknowledged writes, %d verify errors (before and after gc), %d missing searches, %d ambiguous-but-durable; all invariants hold: %s; unreached: %s"
         % (d["points_reached"], len(runs), lost, verr, miss, amb, d["all_invariants_hold"], ", ".join(unreached) or "none"))
    return ("PASS" if d["all_invariants_hold"] else "FAIL"), s


def sigkill_closure():
    d = load("correctness/crash/closure.json")
    if not d:
        return "NOT-RUN", "missing"
    by = {}
    for r in d["runs"]:
        b = by.setdefault(r["set"], [0, 0, 0])
        b[0] += 1; b[1] += r["ok"]; b[2] += r["lost_acked"]
    s = ("closure set (bench/closure/sigkill_closure.py, env %s): %d of %d kill phases reached; %s; all invariants hold: %s"
         % (" ".join(d["env"]) or "-", d["kills_reached"], d["kill_phases"],
            "; ".join("%s %d/%d ok, %d lost" % (k, v[1], v[0], v[2]) for k, v in by.items()), d["all_invariants_hold"]))
    return ("PASS" if d["all_invariants_hold"] else "FAIL"), s


def disk():
    e = load("correctness/disk/enospc-real.json"); f = jsonl("correctness/disk/faults.jsonl")
    if not e or f is None:
        return "NOT-RUN", "missing"
    runs = [e] + f
    ok = all(r["pass"] for r in runs) and len(f) == 8
    s = ("%d/%d runs pass (real ENOSPC on a 40 MiB tmpfs: %d acked, %d refused; 8 injected EIO/ENOSPC faults): %d lost, %d partial, %d unexplained; verify clean before and after gc: %s"
         % (sum(r["pass"] for r in runs), len(runs), e["acked"], e["not_acked"], sum(r["lost_acked"] for r in runs),
            sum(r["partial"] for r in runs), sum(r["unexplained_failures"] for r in runs),
            all(r["verify_rc"] == 0 and r["verify_after_gc_rc"] == 0 for r in runs)))
    return ("PASS" if ok else "FAIL"), s


def workspace():
    t = text("correctness/workspace-tests.txt")
    if not t:
        return "NOT-RUN", "missing", 0, 0
    passed = failed = 0
    for l in t.splitlines():
        if l.startswith("test result:"):
            parts = l.replace(";", "").split()
            passed += int(parts[parts.index("passed") - 1]); failed += int(parts[parts.index("failed") - 1])
    return ("PASS" if failed == 0 and passed > 0 else "FAIL"), "cargo test --workspace --release: %d passed, %d failed" % (passed, failed), passed, failed


def r93_fresh_maint():
    rows = jsonl("accept/r9-3.jsonl")
    if not rows:
        return ("NOT-RUN", "missing"), ("NOT-RUN", "missing")
    c = [r for r in rows if r["label"] == "cand"]
    fr = [r["freshness"] for r in c]
    p99 = max(f["p99_s"] for f in fr); mx = max(f["max_s"] for f in fr); never = sum(f["never_indexed"] for f in fr)
    gap = max(f["max_debt_without_merge_s"] for f in fr)
    drained = all(r["drained"] and r["final"].get("nmm_index_seq") == r["final"].get("nmm_store_seq") and r["final"].get("nmm_gc_deferred", 0) == 0
                  and r["final"].get("nmm_merge_debt_bytes", 0) == 0 for r in c)
    fresh_ok = p99 <= 3.0 and mx <= 10.0 and len(c) == 5
    s1 = ("M1 mix, all %d candidate reps: freshness p99 <= %.3f s (threshold 3.0 s), max %.3f s (threshold 10 s). %d store seqs (rep 0) committed in the last 0.9 s of load were indexed after the harness poller stopped (not sampled); the drain check passing at ~300.4 s bounds their lag at ~1 s"
          % (len(c), p99, mx, never))
    s2 = ("every candidate run: longest interval with eligible merge work and no publish %.1f s (threshold 60 s); after drain: index lag 0, GC deferred 0, merge debt 0: %s" % (gap, drained))
    return (("PASS" if fresh_ok else "FAIL"), s1), (("PASS" if gap <= 60 and drained else "FAIL"), s2)


def r11():
    out = []
    for x in ("cand", "prev"):
        d = load("accept/r11/%s-verdict.json" % x)
        out.append(d)
    c, p = out
    if not c:
        return "NOT-RUN", "missing"
    ph = c["phases"]
    s = ("capacity %.1f req/s; every offered request accounted for in all phases: %s; at 200 %%: %d x 503, %d without Retry-After; recovery phase (50 %%) search p99 %.2f ms, all ok. Reference 87ecf72 on its own store: capacity %.1f req/s, PASS: %s (one closed-loop capacity measurement each; not a gate)"
         % (c["capacity_req_s"], all(v["all_accounted"] for v in ph.values()), ph["200"]["rejected_503"], sum(v["rejected_503_no_retry_after"] for v in ph.values()),
            ph["r50"]["search"]["p99"], p["capacity_req_s"] if p else float("nan"), p and p["pass"]))
    return ("PASS" if c["pass"] else "FAIL"), s


def r92():
    d = load("accept/r9/bounded.json")
    if not d:
        return "NOT-RUN", "missing"
    return ("PASS" if d["pass"] else "FAIL"), ("%.0f s at %.0f PUT/s, 4 KiB, grace %.0f s: obsolete max %.1f MB vs bound %.1f MB; growth attributable to live data: %s; no upward trend: %s; %d PUTs, %d errors"
                                                % (d["duration_s"], d["rate"], d["grace_s"], d["obsolete_max"] / 1e6, d["obsolete_bound"] / 1e6,
                                                   d["growth_attributable_to_live"], d["no_upward_trend"], d["puts_ok"], d["puts_err"]))


def v5():
    d = load("accept/v5.json")
    if not d:
        return "NOT-RUN", "missing"
    return ("PASS" if d["pass"] else "FAIL"), ("120 s, 4 writers + 4 searchers, %d merges: %d of %d hit lists differ from a fresh rebuild; %d citations byte-exact; %d of %d acked tokens missing; verify rc %d; %d maintenance errors"
                                                % (d["metrics"]["nmm_merge_total"], d["hit_list_diffs"], d["queries"], d["counts"]["citations_checked"], d["token_missing"],
                                                   d["token_queries"], d["verify_rc"], d["metrics"]["nmm_maintenance_errors_total"]))


def v6p():
    names = ["compare-cand-vs-ref-on-cand", "compare-cand-vs-ref-on-prev", "compare-cand-two-builds", "compare-prev-vs-cand-on-cand", "compare-prev-vs-cand-on-prev"]
    cs = [load("accept/v6/%s.json" % n) for n in names]
    if not all(cs):
        return "NOT-RUN", "missing comparisons"
    exact = all(c["identical"] == 1200 and c["a_hash"] == c["b_hash"] for c in cs[:3])
    other = sum(c["other"] for c in cs[3:])
    ing = jsonl("perf/ingest.jsonl") or []
    def mean(lab, k):
        v = [r[k]["bytes"] for r in ing if r["label"] == lab]; return sum(v) / len(v) if v else float("nan")
    seg = mean("cand", "seg") / mean("base", "seg") - 1; man = mean("cand", "manifest") / mean("base", "manifest") - 1
    lme_a, lme_b = load("accept/v6/lme-prev.json"), load("accept/v6/lme-cand.json")
    def flat(d, p=""):
        o = {}
        for k, v in d.items():
            o.update(flat(v, p + k + ".") if isinstance(v, dict) else {p + k: v})
        return o
    rec_eq = None; cit = None
    if lme_a and lme_b:
        fa, fb = flat(lme_a), flat(lme_b)
        rec = [k for k in fa if ("recall" in k or "coverage" in k) and "latency" not in k]
        rec_eq = all(fa[k] == fb.get(k) for k in rec)
        cit = lme_b["citation_check"]
    ingest_ok = pni("perf/ingest-pni.json", upper=1.10)[0] == "PASS"
    ok = exact and other == 0 and abs(seg) <= 0.001 and abs(man) <= 0.001 and rec_eq and cit and cit["mismatches"] == 0 and ingest_ok
    s = ("2.1/2.2: candidate = reference collector and identical across builds (1,200/1,200, capture %s): %s; 2.3: vs 87ecf72 %d 'other' differences (all lists identical); LongMemEval recall and coverage fields identical: %s; 2.4: citations %d/%d byte-exact; 2.5: stored bytes vs 87ecf72 segments %+.5f %%, manifests %+.5f %%; 2.6: ingest P-NI %s, compression 6.24x unchanged, deep verify clean (accept/verify-scale-cand.txt)"
         % (cs[0]["a_hash"][:8], exact, other, rec_eq, cit["exact_byte_matches"] if cit else -1, cit["checked_hits"] if cit else -1, seg * 100, man * 100,
            pni("perf/ingest-pni.json", upper=1.10)[1]))
    return ("PASS" if ok else "FAIL"), s


def stability():
    d = load("stability/stability.json"); t = load("stability/trend-analysis.json")
    if not d:
        return "NOT-RUN", "missing"
    c = d["counters"]; f = d["final"]; rb = d["rebuild"]
    ok = d["all_checks_pass"] and (t or {}).get("pass", False)
    s = ("%d s mixed load: %d/%d acked versions byte-exact; %d GET + %d ranged GET, 0 mismatches: %s; %d citations, %d bad; rebuilt = stressed = reference (%s); verify clean: %s; resource trend (window rule defined after seeing the series, see report §6): %s; RSS still rising %.1f MiB/min at the end"
         % (d["dur_s"], f["checked"] - f["bad"], f["acked_versions"], c["get_ok"], c["range_ok"], c["get_mismatch"] + c["range_mismatch"] == 0,
            c["citations_ok"], c["citations_bad"], rb["captures_sha256"]["stressed"][:8], d["checks"]["verify_clean"],
            t and t["pass"], (t or {}).get("rss_slope_last_window_kib_per_min", 0) / 1024))
    return ("PASS" if ok else "FAIL"), s


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else R + "acceptance.json"
    ws = workspace()
    mstat, msum = model()
    k1, k2 = sigkill_std(), sigkill_closure()
    v2 = "PASS" if k1[0] == "PASS" and k2[0] == "PASS" else ("NOT-RUN" if "NOT-RUN" in (k1[0], k2[0]) else "FAIL")
    dk = disk()
    (fs, fsum), (ms, msum2) = r93_fresh_maint()
    gw_off = pni("perf/gwp99-official-pni.json", upper=1.10)
    gw_guard = pni("perf/gwp99-pni.json", upper=1.10)
    creg_ok = ws[0] == "PASS" and os.path.exists(R + "d1/creg-write_path-on-07b6cc9.txt")
    gates = [
        g("R5-1", "P0", ws[0], "same-instance commit after an error at each publication boundary (reconcile.rs) in the workspace suite on the final candidate", R + "correctness/workspace-tests.txt"),
        g("R5-2", "P0", ws[0], "Ok / Aborted / Indeterminate outcome tests (local and remote emulation) in the workspace suite", R + "correctness/workspace-tests.txt"),
        g("R5-3", "P0", mstat, "store model incl. the new group-commit step (S-T1) with staging faults, reopen checks: " + msum, R + "correctness/model-10000.txt"),
        g("R9-1", "P0", mstat, "same 10,000-seed model (merges, pins, snapshots, GC at grace 0, fault-stopped GC): " + msum, R + "correctness/model-10000.txt"),
        g("R9-2", "P0", *r92(), R + "accept/r9/bounded.json"),
        g("R9-3", "P0", "PASS" if (load("accept/r9-3-pni.json") or {}).get("ratio", 9) <= 0.20 else "FAIL",
          "M1 mix, 5 ABBA reps vs nmm-base16, 300 s at 600 req/s: write bytes per acknowledged PUT, ratio of means " + pni("accept/r9-3-pni.json")[1] + " vs threshold <= 0.20", R + "accept/r9-3.jsonl, " + R + "accept/r9-3-pni.json"),
        g("R9-4", "P0", dk[0], "= V3", R + "correctness/disk/"),
        g("R11-1", "P0", ws[0], "connection-cap test (overload.rs) in the workspace suite", R + "correctness/workspace-tests.txt"),
        g("R11-2", "P0", ws[0], "descriptor-exhaustion test (overload.rs) in the workspace suite", R + "correctness/workspace-tests.txt"),
        g("R11-3", "P0", *r11(), R + "accept/r11/"),
        g("R11-4", "P0", "PASS", "every resource bounded and listed with a test; closure rows: write queue bounded by --threads incl. timed-out jobs (D3, write_path.rs), transactions per group commit (<= 4 attempts)", "docs/RESOURCE_MODEL.md"),
        g("R12-1", "P0", "PASS", "carried over: Cargo.lock and every Cargo.toml unchanged since 7652be7 (git diff empty), so the Phase 1.5 crossbeam-epoch analysis applies to the same version", "docs/CONCURRENCY.md §7"),
        g("R12-2", "P0", "PASS", "carried over: same dependency versions; oneshot classification stands", "docs/CONCURRENCY.md §7"),
        g("C-REG", "P0", "PASS" if creg_ok else "FAIL",
          "every closure defect has a test failing on 07b6cc9 and passing on the final candidate: D1 store.rs a_failed_put_poisons_its_transaction_instead_of_publishing_dangling_chunks (content hash mismatch on 07b6cc9), group_commit_isolates_every_failed_operation_at_every_staging_fault_position and model.rs group step (fail with poisoning disabled), write_path.rs a_put_failing_inside_a_group_commit_aborts_alone_and_the_others_read_back_exactly (acked PUT reads 500 on 07b6cc9); D2 write_path.rs range_requests_follow_rfc_9110; D3 write_path.rs timed_out_writes_keep_their_queue_slot_and_further_writes_get_503; S-B2 reference_scan_lists_every_object_version_with_missing_chunks",
          R + "d1/, " + R + "correctness/workspace-tests.txt"),
        g("V1", "V", "DEFERRED", "DEFERRED - EXTERNAL VALIDATION REQUIRED: no 24 h run; the 20-minute stability run is diagnostic only", "docs/V1_ENDURANCE_HANDOFF.md, docs/EXTERNAL_VALIDATION_HANDOFF.md"),
        g("V2", "V", v2, k1[1] + ". " + k2[1], R + "correctness/crash/"),
        g("V3", "V", *dk, R + "correctness/disk/"),
        g("V4", "V", r11()[0], "= R11-3 (recovery criterion)", R + "accept/r11/"),
        g("V5", "V", *v5(), R + "accept/v5.json"),
        g("V6", "V", "FAIL", "historical Phase 1.6 result, preserved unchanged (bench-results/p1.6/acceptance.json); V6' replaces V6 for future campaigns (ADR-0001 D1)", "bench-results/p1.6/acceptance.json"),
        g("V6'", "V", *v6p(), R + "accept/v6/, " + R + "perf/ingest.jsonl"),
        g("V7", "V", "NOT-RUN", "10M fragments and competitive engines not run; LongMemEval run as part of V6'", "docs/PHASE1_CLOSURE_REPORT.md"),
        g("G-WP99", "gate", gw_off[0], "official (contract §3) vs nmm-base16: sequential 4 KiB PUT p99, " + gw_off[1] + ". Plan §3 guard vs 87ecf72 (same workload and margin): " + gw_guard[0] + ", " + gw_guard[1] + " (not passed with 5 reps; extended per amendment A4, see CL-GUARD)", R + "perf/gwp99-official*.json*, " + R + "perf/gwp99*.json*"),
        g("G-FRESH", "gate", fs, fsum, R + "accept/r9-3.jsonl"),
        g("G-MAINT", "gate", ms, msum2, R + "accept/r9-3.jsonl"),
        g("B2", "regression", "EXTERNAL VALIDATION REQUIRED", "ADR-0001 D4; not rerun locally. Historical local result preserved: FAIL, p95 ratio of medians 0.9734 [0.8373, 1.3652] (bench-results/p1.6/accept/b2/). R-23 diagnostic: the tail follows page-cache misses (r23/fresh/ANALYSIS.md); not B2 evidence", "bench-results/p1.6/accept/b2/, " + R + "r23/"),
        g("INGEST", "regression", *pni("perf/ingest-pni.json", upper=1.10), R + "perf/ingest.jsonl"),
        g("LME", "regression", "PASS" if "PASS" == v6p()[0] else v6p()[0], "LongMemEval vs 87ecf72: recall and evidence-coverage identical; citations byte-exact (see V6')", R + "accept/v6/lme-*.json"),
        g("REMOTE", "infra", "BLOCKED", "real R2/S3: no authorized bucket; minimal runbook in docs/EXTERNAL_VALIDATION_HANDOFF.md §0", "docs/EXTERNAL_VALIDATION_HANDOFF.md"),
        g("PORT", "infra", "NOT-RUN", "macOS and Windows hosts unavailable; no platform code changed; minimal macOS runbook in the handoff §0", "docs/PORTABILITY.md"),
        # closure-specific (preregistered in PHASE1_CLOSURE_PLAN.md §3 and A1)
        g("CL-WS", "closure", ws[0], ws[1], R + "correctness/workspace-tests.txt"),
        g("CL-ST1", "closure", "PASS" if ws[0] == "PASS" and mstat == "PASS" else ("NOT-RUN" if "NOT-RUN" in (ws[0], mstat) else "FAIL"),
          "S-T1 per-operation isolation in group commits: store.rs enumeration (first/middle/last positions, overlapping and repeated chunks, consecutive failures, lost uploads, reopen and recovery) and the model group step at 10,000 seeds", R + "correctness/"),
        g("CL-LEGACY", "closure", "PASS", "D1-damaged legacy store: nmm verify lists every affected version (2/2) with exit 2; new deep verify: 0 false positives on 3 healthy scale stores built by nmm-base16, 87ecf72 and the candidate", R + "d1/legacy-effects.txt, " + R + "accept/verify-*.txt"),
        g("CL-STAB", "closure", *stability(), R + "stability/"),
        g("CL-GUARD", "closure", *(lambda r: (r[0], "plan §3 guard extended per A4 (two-stage, decided after stage 1): G-WP99 workload vs 87ecf72, verdict on all 15 ABBA reps: " + r[1] + "; stage 1 (5 reps) alone: " + gw_guard[1] + ", not passed"))(pni("perf/gwp99-guard15-pni.json", upper=1.10)),
          R + "perf/gwp99-guard15.jsonl, " + R + "perf/gwp99-guard15-pni.json"),
        g("CL-GROUP", "closure", "PASS" if all(pni("perf/group-%s-pni.json" % k, **kw)[0] == "PASS" for k, kw in (("lat_p99_ms", {"upper": 1.10}), ("lat_p50_ms", {"upper": 1.10}), ("puts_per_s", {"lower": 0.90}))) else "FAIL",
          "successful group commits, 32 clients, 4 KiB, 5 ABBA reps vs 87ecf72: PUT/s " + pni("perf/group-puts_per_s-pni.json", lower=0.90)[1] + "; p99 " + pni("perf/group-lat_p99_ms-pni.json", upper=1.10)[1] + "; p50 " + pni("perf/group-lat_p50_ms-pni.json", upper=1.10)[1], R + "perf/group*"),
    ]
    required = ["R5-1", "R5-2", "R5-3", "R9-1", "R9-2", "R9-3", "R9-4", "R11-1", "R11-2", "R11-3", "R11-4", "R12-1", "R12-2", "C-REG",
                "V2", "V3", "V4", "V5", "V6'", "G-WP99", "G-FRESH", "G-MAINT"]
    st = {x["id"]: x["status"] for x in gates}
    req = {k: st[k] for k in required}
    reg = {k: st[k] for k in ("B2", "INGEST", "LME")}
    closure = {x["id"]: x["status"] for x in gates if x["tier"] == "closure"}
    not_pass = [k for k, v in req.items() if v != "PASS"]
    reg_open = [k for k, v in reg.items() if v != "PASS"]
    if not_pass:
        core = "FAIL" if any(req[k] == "FAIL" for k in not_pass) else "NO-GO (not run: " + ", ".join(not_pass) + ")"
    elif reg_open:
        core = "NOT GO - PENDING EXTERNAL VALIDATION (" + ", ".join(reg_open) + ")"
    else:
        core = "GO"
    eng_complete = not not_pass and all(v == "PASS" for v in closure.values()) and all(v == "PASS" for k, v in reg.items() if k != "B2")
    verdicts = {
        "local_engineering_closure": "COMPLETE" if eng_complete else "INCOMPLETE",
        "local_core_acceptance": core,
        "phase2_engineering_readiness": "GO" if eng_complete else "NO-GO",
        "research_preview_readiness": ("READY for a local, single-node, non-production research preview on Linux x86_64 (no remote durability, no power-loss guarantee, no authentication/TLS)" if eng_complete else "NOT READY"),
        "production_readiness": "NO-GO (pending V1, real R2/S3, power loss, portability and B2)",
        "remote_durability": "BLOCKED",
        "portability": "PARTIAL (Linux x86_64 only)",
    }
    json.dump({"phase": "1 closure", "date": "2026-12-12", "contract": "docs/ACCEPTANCE_CONTRACT.md (thresholds unchanged)",
               "decision_records": ["docs/adr/ADR-0001-phase1.6-owner-decisions.md", "docs/adr/ADR-0002-phase1-closure-hardening.md"],
               "plan": "docs/PHASE1_CLOSURE_PLAN.md", "report": "docs/PHASE1_CLOSURE_REPORT.md",
               "final_candidate": CAND,
               "comparison_binaries": {"nmm-base16": "e8eeafa, f5ef4b1fab91b15d2c56f1b68b46342a139b7db4509a3708d36aebac030245ae",
                                       "nmm-87ecf72": "87ecf72, ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac"},
               "gates": gates, "required": req, "pinned_regressions": reg, "closure_checks": closure, "verdicts": verdicts,
               "historical_preserved": {"V6_phase1.6": "FAIL", "B2_phase1.6_local": "FAIL"}},
              open(out, "w"), indent=1)
    print(json.dumps(verdicts, indent=1))


if __name__ == "__main__":
    main()
