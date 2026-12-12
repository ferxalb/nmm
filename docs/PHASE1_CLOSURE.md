# NMM — Phase 1 closure report

> **Updated at the Phase 1 closure (2026-12-12, [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md)).**
> Section 0 is the current state. Section 0.H (the former §0 and §0.1, Phase 1.6) and sections
> 1–6 (Phase 1.5) are kept unchanged as history.

## 0. Current closure state (Phase 1 closure)

**Final candidate:** the `crates/` tree of `e588f57`, binary sha256
`1f0da36638f242dd00d300932e86d419b33ce12a4412a70994ef585b43220428` (rustc 1.99.0, built at
`/home/user/nmm`). It replaces `87ecf72`, which has defect D1: an acknowledged-write loss when a
PUT fails inside a group commit. Full report: [PHASE1_CLOSURE_REPORT.md](PHASE1_CLOSURE_REPORT.md).
Matrix: `bench-results/phase1-closure/acceptance.json`. Plan:
[PHASE1_CLOSURE_PLAN.md](PHASE1_CLOSURE_PLAN.md).

| Verdict | Status |
|---|---|
| Local engineering closure | **INCOMPLETE**: the A4 write-latency guard vs `87ecf72` failed (p99 1.060 [0.923, 1.113]; cause not identified). Everything else passed, including the 10,000-seed model |
| Local core acceptance (contract §1) | **NOT GO — PENDING EXTERNAL VALIDATION (B2)** |
| Phase 2 engineering readiness | **NO-GO** until the guard result is attributed or the owner decides |
| Research Preview readiness | **NOT READY** (same condition) |
| Production readiness | **NO-GO** |

Fixed: D1 (P0, per-operation isolation in group commits, S-T1), D2 (HTTP `Range`) and D3 (write
queue bound). Added detection for stores damaged by D1: `nmm verify` reference scan, and the
catalog/footer check in deep verify (S-B2).

### 0.H Phase 1.6 closure state (history)


**Final candidate:** commit `87ecf72`, binary sha256
`ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac` (rustc 1.99.0,
`cargo build --release`, x86_64-unknown-linux-gnu, built at `/home/user/nmm`). Performance
gates were measured on `dea6414` (`dd36aa8b…9c6e`). The final candidate differs from it only by
a start-up clamp for small merge budgets. The gates that change reaches were rerun
(PHASE1.6.md §0). Matrix: `bench-results/p1.6/acceptance.json`.

| Verdict | Status | Basis |
|---|---|---|
| **Local core stability** | **FAIL** | The Phase 1.5 failures R9-3 (now 0.149 [0.140, 0.157] vs ≤ 0.20), R11-3/V4 and V5 (now 0/280) **pass**. Every integrity, crash and disk-pressure gate passes again. Two gates fail. **V6** as historically written fails: hit lists differ from the Phase 1.4 binary only in the order of equal-score hits, which Phase 1.6 made canonical; stored bytes are not identical. The pinned retrieval regression **B2** fails: the p95 upper CI is 1.365 against a 1.10 margin, from one candidate rep. The proposed V6′ passes and needs owner approval; it does not replace V6 |
| **Remote durability** | **BLOCKED** | no authorized R2/S3 bucket; emulator only |
| **Portability** | **PARTIAL** | Linux x86_64 only |
| **Production readiness** | **NO-GO** | V1 (24 h) DEFERRED — EXTERNAL VALIDATION REQUIRED; remote durability blocked; power loss untested; local core not GO |

Resolved since Phase 1.5:

- R-16: inline merges, replaced by split-phase merges. Write p99 ratio is now 0.74; it was ×2.00.
- R-20: cross-build hit order, replaced by the canonical collector.
- R-21: checkpoint ignored after merges, fixed by the longest-prefix checkpoint load.

New risks:

- R-23: B2 tail, cause not established.
- R-24: the equal-score order changed once (compatibility contract in ARCHITECTURE.md §16.7).
- R-25: residual write bytes are filesystem metadata.

External handoff and owner decisions: [EXTERNAL_VALIDATION_HANDOFF.md](EXTERNAL_VALIDATION_HANDOFF.md).

### 0.1 Owner decisions (2026-12-12, [ADR-0001](adr/ADR-0001-phase1.6-owner-decisions.md))

| Decision | Outcome |
|---|---|
| V6′ | **Approved** as the permanent successor of V6 for future campaigns. The Phase 1.6 V6 FAIL stays as recorded. |
| G-WP99, G-FRESH, G-MAINT | **Approved** as mandatory engineering gates, with thresholds and procedures unchanged. |
| Canonical tie order | **Approved**: score desc, namespace asc, fragment hash asc (ARCHITECTURE.md §16.8). |
| B2 | **External validation required**. The local FAIL, its raw data and R-23 are preserved. The margin stays 1.10. |

The prospective acceptance contract is [ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md).

| Verdict | Status |
|---|---|
| Historical local core stability (original rule) | **FAIL**, unchanged |
| Prospective local core stability (new contract, Phase 1.6 evidence, informative) | **NOT GO — PENDING EXTERNAL VALIDATION (B2)**. Every required gate passes, including V6′ and the three engineering gates. The B2 pinned regression is pending (`bench-results/p1.6/acceptance-prospective.json`) |
| Remote durability | BLOCKED |
| Portability | PARTIAL |
| Production readiness | **NO-GO**, pending V1, real R2/S3, power loss and B2 |

**Phase 1 is closed locally.** Candidate `87ecf72` is frozen, and Phase 1.7 is not opened. Every
remaining item belongs to external validation environments.

---

Phase 1 (sessions 1–7, phases 1.0–1.5) built a content-addressed store with lexical retrieval:
chunking, compression, immutable manifests, writer fencing, filesystem and S3-compatible
backends, a partitioned BM25 index with byte-exact citations, and an HTTP server. This report
closes Phase 1 with four separate verdicts, stated against evidence. Phase 1.5 details:
[PHASE1.5.md](PHASE1.5.md). Gates and amendments: [PHASE1.5_PLAN.md](PHASE1.5_PLAN.md).
Machine-readable matrix: `bench-results/p1.5/acceptance.json`.

**Final candidate:** commit `90e446c`, binary `nmm-final`, sha256
`32671442c6a120299b019d981099e02350651453f6eceea445fa1a5e166e7632` (rustc 1.99.0,
`cargo build --release`, x86_64-unknown-linux-gnu).

## 1. Verdicts

| Verdict | Status | Basis |
|---|---|---|
| **Local core stability** | **FAIL** | Integrity and crash-consistency gates pass: R-5, R9-1, R9-2, R9-4/V3, R-11 intake, R-12, C-REG, V2. Four pre-registered criteria fail: R9-3 write amplification (0.789 vs ≤ 0.2), R11-3/V4 recovery (periodic latency spikes from inline merges), and V5 rebuild equality (71/280 hit lists). V6 is PARTIAL. These are performance and determinism failures. No data-loss, corruption or memory-safety defect is open. |
| **Remote durability** | **BLOCKED** | No authorized R2/S3 credentials or bucket. Conditional-create semantics, the R-5 reconciliation and GC are validated only against the in-process S3 emulator (`s3_emulated.rs`), including lost responses and late-landing creates. `s3_real.rs` exists and is unrun. |
| **Portability** | **PARTIAL** | Linux x86_64 tested. Windows (mingw) compiles in Phase 1.4 and was not executed; macOS not built. Phase 1.5 added only Unix `cfg`-gated `libc::statvfs` to platform code. [PORTABILITY.md](PORTABILITY.md). |
| **Production readiness** | **NO-GO** | V1 (24 h endurance) is DEFERRED to external validation; remote durability is BLOCKED; power-loss durability is untested (SIGKILL is not power loss); and local core stability is not GO. |

The verdict rule is the one frozen before Phase 1.5 (PHASE1.5_PLAN.md §3): local core stability
is GO only if every P0 gate and V2–V6 pass. No threshold was changed after a result was seen.

## 2. What is established (local, Linux, this host)

- **Integrity.** Byte-exact reads and citations: every citation checked in Phase 1.5 matched
  (82,277 under concurrent load, 2,914 in LongMemEval). Deep verify clean after every crash,
  fault and disk-full run.
- **Commit protocol.** Immutable manifests published by conditional create; writer fencing by
  lease; every commit outcome is `Ok`, `Aborted` or `Indeterminate`, decided from authoritative
  state without a restart (R-5). Store model: 10,000 seeds with faults, merges, GC, pins and
  snapshots, 0 failures.
- **Crash consistency under SIGKILL.** On the final binary, 49 kill points (commit, reconcile, merge, GC, index): 0 lost acknowledged writes, deep verify clean before and after GC, and the index catches up. Eight index-checkpoint points were not reached and are not claimed.
- **Disk pressure.** On the final binary: real ENOSPC and 8 injected I/O faults. In all 9 runs, 0 acknowledged writes were lost, every failed write carried an explicit outcome (`rejected`, `aborted`, `indeterminate`), writes recovered, and verify was clean.
- **Bounded obsolete storage.** Obsolete bytes stay under the configuration bound
  (grace + 2 × interval) × write rate × record cost (R9-2, measured 49.5 MB vs a 105.3 MB bound).
- **Overload.** Connections, queue, bodies, idle time, queueing time and write wait are bounded;
  overload produces 503 + `Retry-After` with every request accounted for; descriptor exhaustion
  does not stop the server.
- **Third-party reports.** crossbeam-epoch (Miri) and oneshot (TSan) reproduced, minimized and
  classified with evidence (CONCURRENCY.md §7).

## 3. What is not established

| Gap | Status | Where it is handed off |
|---|---|---|
| 24 h endurance (V1) | DEFERRED — EXTERNAL VALIDATION REQUIRED | [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md) |
| Real R2/S3 behaviour | BLOCKED | `crates/nmm-core/tests/s3_real.rs` with `NMM_S3_REAL_TESTS=1` and a dedicated bucket |
| Power-loss durability | untested | needs physical power cuts on target hardware |
| Windows and macOS execution | NOT-RUN | PORTABILITY.md |
| 10M-fragment scale, competitive engines (V7) | NOT-RUN | PHASE1.5.md §4 |
| Cross-build retrieval determinism | not a guarantee (I-R1 holds per index generation) | risk R-20 |
| Write latency under maintenance | p99 PUT latency ×2.0 and periodic spikes from inline merges (R-16) | PHASE1.5.md §3 |
| Write amplification in mixed load | 0.79× the baseline; per-commit index writes dominate | PHASE1.5.md §3, R9-3 |

## 4. Failed or partial Phase 1.5 gates (kept as recorded)

| Gate | Status | Criterion → result |
|---|---|---|
| R9-3 | FAIL | write bytes per acknowledged PUT ≤ 0.2 × baseline in the P1-C mix → 0.789 [0.744, 0.865] |
| R11-3 / V4 | FAIL | p99 back under 2 × steady from 10 s after overload → spikes recur at about 1 per 2.7 s (one per merge) on `nmm-final`; the baseline passes. Accounting, 503 + `Retry-After` and goodput (1.013) pass. |
| V5 | FAIL | hit lists after quiescence equal a fresh rebuild → 71/280 differ; the baseline's own fresh builds differ too (R-20) |
| V6 | PARTIAL | hit lists identical on the same store, citations byte-exact, ingest P-NI pass; "stored bytes identical" not met (the baseline varies by 2.2 KB between its own runs; manifests +41 B for the operation id) |
| V1 | DEFERRED — EXTERNAL VALIDATION REQUIRED | not run (amendment M2) |

**Observed p99 write-latency regression (reported, not waived):** sequential 4 KiB PUTs, 5 ABBA
reps: p99 ratio 2.00 [1.85, 2.12] (baseline 5.8–6.1 ms, candidate 11.3–11.7 ms per rep). PUT p99
at 50 % mixed load after overload is 320.8 ms on `nmm-final`.

Phase 1.4's B2 FAIL (latency, against the Phase 1.3 binary) is historical and stays FAIL; Phase
1.5's own B2 P-NI measurement passes (p95 ratio 0.983 [0.953, 1.077]).

## 5. Risk register

See PHASE1.5.md §5 (R-15 … R-22, R-P1); the same entries are in `acceptance.json`.

## 6. External validation handoff

1. **V1 endurance**: run `bench/p15/soak.py` for ≥ 24 h on dedicated hardware with the frozen
   binary, then `v5_concurrent.py`, per [V1_ENDURANCE_HANDOFF.md](V1_ENDURANCE_HANDOFF.md).
2. **Remote durability**: `NMM_S3_REAL_TESTS=1 cargo test -p nmm-core --test s3_real --release`
   against a dedicated R2 and S3 bucket (setup in the test file); then a SIGKILL campaign
   against the remote backend.
3. **Power loss**: repeat `bench/p15/sigkill_points.py`'s write pattern with physical power
   cuts on the target storage, checking acknowledged writes and deep verify.
4. **Portability**: run the workspace tests on Windows and macOS hosts.
