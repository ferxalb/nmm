# NMM — Phase 1 closure report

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
| **Local core stability** | <<LOCALVERDICT>> | <<LOCALBASIS>> |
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
- **Crash consistency under SIGKILL.** <<SIGKILLLINE>>
- **Disk pressure.** <<DISKLINE>>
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
<<GAPEXTRA>>

## 4. Failed or partial Phase 1.5 gates (kept as recorded)

<<FAILS>>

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
