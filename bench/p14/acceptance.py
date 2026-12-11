#!/usr/bin/env python3
"""Write bench-results/p1.4/acceptance.json: the Phase 1.4 acceptance matrix (gates frozen in
docs/PHASE1.4_PLAN.md) plus the risk register. Status values: PASS, FAIL, BLOCKED, NOT-RUN.
Edit the GATES table when a result changes; the verdict follows the plan's rule."""
import json, sys

GATES = [
    # id, tier, status, summary, evidence
    ("A1", "P0-A", "PASS", "unsafe inventory U1-U5 with preconditions and enforcement; U1 qualified (external mutation)", "docs/CONCURRENCY.md §6"),
    ("A2", "P0-A", "PASS", "invariants I-IX2, I-IX3a, I-IX5, I-IX6, I-B1, I-B2 tested or qualified", "docs/INVARIANTS.md"),
    ("A3", "P0-A", "PASS", "ENOSPC/EIO at 4 checkpoint points (lifecycle.rs) and SIGKILL at the same points", "crates/nmm-index/tests/lifecycle.rs; correctness/sigkill-ckpt.json.gz"),
    ("A4", "P0-A", "PASS", "bounded recovery: one replay per corrupt generation, <= 3 candidates, replay memory <= 4 MiB + 64 KiB", "docs/FAILURE_MODEL.md"),
    ("A5", "P0-A", "PASS", "F1, F2 fixed with regression tests failing on 4355268; no sanitizer finding in NMM code", "baseline-regressions.txt; docs/AUDIT.md"),
    ("B1", "P0-B", "PASS", "strict byte budgets enforced (unit tests, Loom, lifecycle admission test)", "crates/nmm-index/src/{budget,cache}.rs"),
    ("B2", "P0-B", "FAIL", "candidate churn p95 per rep 10.57/9.57/9.92/9.64/9.85 ms: rep 1 > 10 ms; median 9.85 vs baseline 9.99 ms (no regression); VmHWM <= 234 MiB; hit lists identical in 10/10 runs", "b2.tar.gz"),
    ("B3", "P0-B", "PASS", "60 cells: 0 of 1,226 budget samples over limit; 0 rejections in real-namespace cells", "b3.tar.gz"),
    ("B4", "P0-B", "PASS", "1,500 s, 340,692 queries: RSS +6.1 MiB (limit +16 MiB), 0 budget samples over limit", "b4/verdict.json"),
    ("B5", "P0-B", "PASS", "cgroup v1 peak reported next to VmHWM for every B2/B3/B4 run", "b2.tar.gz, b3.tar.gz, b4/"),
    ("C1", "P0-C", "PASS", "store model seeds 0-9,999 pass with fault injection; index model seeds 0-323 pass", "correctness/model-shards.txt"),
    ("C2", "P0-C", "PASS", "5 Loom models at preemption bound 3 on production cache code; 3 mutations caught", "correctness/loom.txt"),
    ("C3", "P0-C", None, None, "correctness/miri.txt"),
    ("C4", "P0-C", "PASS", "7 fuzz targets x 1,801 s with ASan, ~286M executions, 0 crashes, 0 oracle failures", "correctness/fuzz-*.gz"),
    ("C5", "P0-C", "PASS", "TSan 59/59 tests; 8 reports, all in third-party oneshot (classified false positives); ASan via fuzzing", "correctness/tsan-full.log.gz"),
    ("C6", "P0-C", "PASS", "SIGKILL at 14 points: 37/42 targeted kills in the main campaign + 12/12 in the checkpoint supplement, which covers the 5 misses; 137,816 acknowledged PUTs, 0 lost, 0 verify errors before and after GC", "correctness/sigkill-main.json.gz, sigkill-ckpt.json.gz"),
    ("P1-A", "P1", "PASS", "cache.rs, budget.rs, sync.rs, fault.rs extracted; lock order defined; store.rs not split (justified)", "docs/ENGINEERING.md §5"),
    ("P1-B", "P1", "PASS", "fio 5 reps + commit-path probe; profiling limited to wall clock (no perf, no PMU)", "fio.tar.gz"),
    ("P1-C", "P1", "PASS", "open loop 25-120 % x concurrency 1-128 plus 200 % overload and recovery; defect H1 found and fixed; no 503 at any load (O5)", "p1c-r2.tar.gz, p1c-r1.tar.gz, h1-conn-burst.txt"),
    ("P1-D", "P1", "NOT-RUN", "10M fragments, competitors, LongMemEval not run in this session", "docs/PHASE1.4.md §P1-D"),
    ("P1-E.cloud", "P1", "BLOCKED", "real R2/S3: no authorized credentials or bucket provided", "docs/PHASE1.4.md §P1-E"),
    ("P1-E.emulator", "P1", "PASS", "S3 emulator tests 7/7", "workspace-tests.txt"),
    ("P1-E.aarch64-linux", "P1", "PASS", "77 passed, 0 failed under qemu-user (2 s3_real early returns)", "portability.txt"),
    ("P1-E.windows", "P1", "NOT-RUN", "13 test executables compiled with mingw; not executed (Wine 9.0 broken)", "portability.txt"),
    ("P1-E.macos", "P1", "NOT-RUN", "not compiled (no SDK)", "docs/PORTABILITY.md"),
]

RISKS = [
    ("R-1", "external process truncates a mapped checkpoint (SIGBUS)", "low", "high"),
    ("R-2", "Windows checkpoint path never executed", "medium", "medium"),
    ("R-3", "B2 latency margin: p95 ~10 ms on this host", "high", "low"),
    ("R-4", "Tantivy mmaps and heap uncharged (RSS > budget)", "high", "medium"),
    ("R-5", "Store instance stays in conflict after an ambiguous commit error", "low", "medium"),
    ("R-P1", "search on a namespace with no visible fragments scans every candidate", "medium", "medium"),
    ("R-6", "fuzz range/codec targets plateau early", "-", "low"),
    ("R-7", "no power-loss test with page-cache loss on real hardware; host flush semantics unverifiable", "-", "high"),
    ("R-8", "no perf/PMU: wall-clock profiling only", "-", "low"),
    ("R-9", "disk grows without bound under sustained writes: full manifest per commit, no GC in serve", "high", "high"),
    ("R-10", "vendored tiny_http fork must track upstream", "medium", "low"),
    ("R-11", "load shedding starts only beyond --queue-depth in-flight requests", "medium", "medium"),
    ("R-12", "Miri Stacked Borrows report inside crossbeam-epoch 0.9.21 (via rayon/BLAKE3 update_rayon)", "unknown", "unknown"),
]


def main(c3_status, c3_summary, out):
    gates = []
    for gid, tier, st, summ, ev in GATES:
        if gid == "C3":
            st, summ = c3_status, c3_summary
        assert st in ("PASS", "FAIL", "BLOCKED", "NOT-RUN"), (gid, st)
        gates.append({"id": gid, "tier": tier, "status": st, "summary": summ, "evidence": ev})
    p0 = [g for g in gates if g["tier"].startswith("P0")]
    verdict = "GO" if all(g["status"] == "PASS" for g in p0) else "PARTIAL"
    doc = {
        "phase": "1.4", "branch": "claude/gifted-einstein-hze4ul", "baseline": "4355268",
        "plan": "docs/PHASE1.4_PLAN.md", "report": "docs/PHASE1.4.md",
        "verdict": verdict,
        "verdict_reason": "P0 gates not all PASS: " + ", ".join(g["id"] for g in p0 if g["status"] != "PASS") if verdict != "GO" else "all P0 gates PASS",
        "open_critical_defects": [],
        "gates": gates,
        "counts": {s: sum(1 for g in gates if g["status"] == s) for s in ("PASS", "FAIL", "BLOCKED", "NOT-RUN")},
        "risks": [{"id": r[0], "risk": r[1], "likelihood": r[2], "impact": r[3]} for r in RISKS],
    }
    json.dump(doc, open(out, "w"), indent=1)
    print(verdict, doc["counts"])


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else "bench-results/p1.4/acceptance.json")
