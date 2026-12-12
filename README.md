# NMM

Agent-native data infrastructure. NMM is a single native Rust executable that combines lossless
content-addressed storage, adaptive compression, deduplication, versioning and snapshots,
lexical/exact/metadata/temporal search, and budget-aware delivery of verifiable context to AI
agents. Deterministic storage and retrieval paths never call an LLM or an embedding model.

**Status: Phase 1 closure (2026-12-12).** The local hardening fixed an acknowledged-write loss: a PUT failing inside a group commit could make other acknowledged PUTs of that commit unreadable. Group commits now isolate each operation. HTTP `Range` and write-queue bounds were also fixed. Local core acceptance is **NOT GO — pending external B2 validation**, and production readiness is **NO-GO** (pending a 24 h endurance run, real R2/S3, power loss and portability). The S3/R2 backend is still emulator-verified only. Read [PHASE1_CLOSURE.md](docs/PHASE1_CLOSURE.md) §0 for the verdicts, [PHASE1_CLOSURE_REPORT.md](docs/PHASE1_CLOSURE_REPORT.md) for evidence, [EXTERNAL_VALIDATION_HANDOFF.md](docs/EXTERNAL_VALIDATION_HANDOFF.md) for what remains, and [INVARIANTS.md](docs/INVARIANTS.md) for the invariants.

NMM uses Rust 2024. The repository pins Rust and Cargo 1.99.0 in [rust-toolchain.toml](rust-toolchain.toml).

```bash
cargo build --release
export NMM_STORE=./.nmm
./target/release/nmm init
./target/release/nmm put code ./src                       # one atomic, deduplicated, compressed commit
./target/release/nmm search code "manifest commit" --budget-tokens 2000
./target/release/nmm search code,docs "manifest commit"   # cross-namespace, global BM25 over the union
#   ── nmm://code/store.rs?v=1#bytes=7752-8388&root=1512…  (score 12.4, line 217)
./target/release/nmm get code store.rs --range 7752-8388   # exact bytes behind the reference
./target/release/nmm snapshot before-refactor              # O(1)
./target/release/nmm ls code --snapshot before-refactor
./target/release/nmm compact --keep-versions 3 --dry-run   # retention-aware compaction (preserves snapshots & pins)
./target/release/nmm verify                                # decode + re-hash every chunk
./target/release/nmm stats
./target/release/nmm serve --listen 127.0.0.1:7700         # HTTP API, group commit, /metrics
```

| doc | contents |
| --- | --- |
| [ARCHITECTURE.md](docs/ARCHITECTURE.md) | data model, formats (incl. format-v2 partitioned index, compaction, pins), commit protocol, invariants, security, risks |
| [DEPLOYMENT.md](docs/DEPLOYMENT.md) | Linux deployment, endpoints, operations (`compact`, `checkpoint`, `gc`), binary footprint |
| [ROADMAP.md](docs/ROADMAP.md) | Project roadmap and phase status |
| [PHASE1_CLOSURE.md](docs/PHASE1_CLOSURE.md) | current Phase 1 verdicts (§0), then Phase 1.6 and Phase 1.5 closure history |
| [PHASE1_CLOSURE_REPORT.md](docs/PHASE1_CLOSURE_REPORT.md) | Phase 1 closure: defects and root causes, patches, measurements, stability and failure campaigns, risks, reproduction |
| [ACCEPTANCE_CONTRACT.md](docs/ACCEPTANCE_CONTRACT.md) | acceptance gates and thresholds for every future campaign |
| [EXTERNAL_VALIDATION_HANDOFF.md](docs/EXTERNAL_VALIDATION_HANDOFF.md) | what only external environments can validate (V1, R2/S3, power loss, macOS/Windows, B2), with a minimal macOS and R2 runbook |
| [PHASE1.6.md](docs/PHASE1.6.md) | Phase 1.6 report: deterministic core and bounded maintenance |
| [PHASE1.md](docs/PHASE1.md) | Phase 1 report: cross-object ingest pipeline, grouped frames, per-namespace policies |
| [PHASE1.1.md](docs/PHASE1.1.md) | Phase 1.1 experimental report: competitive validation, per-workstream GO/PARTIAL/NO-GO verdicts, reproducibility |
| [PHASE1.3.md](docs/PHASE1.3.md) | Phase 1.3 report: baseline reproduction, cache-churn fix, native-kernel gate, correctness fixes, per-workstream verdicts |
| [INVARIANTS.md](docs/INVARIANTS.md) | storage and index invariants, where each is enforced, and the tests that check it |
| [ENGINEERING.md](docs/ENGINEERING.md) | module responsibilities, partition lifecycle, resource accounting, checkpoint format, `unsafe` inventory |
| [NATIVE_KERNELS.md](docs/NATIVE_KERNELS.md) | native-acceleration laboratory: measurement limits, hotspot map, evaluated and rejected kernels, policy |
| [PORTABILITY.md](docs/PORTABILITY.md) | per-target evidence: native, emulated, compiled, not compiled |
| [PHASE1.2.md](docs/PHASE1.2.md) | Phase 1.2 report: audit, reproduction of Phase 1.1 claims, optimizations, 5.5M-fragment scale, per-workstream verdicts |
| [AUDIT.md](docs/AUDIT.md) | Phase 1.3 and Phase 1.2 independent audits: defects found in the Phase 1.1 baseline, their tests and fixes |
| [BENCHMARKS.md](docs/BENCHMARKS.md) | Phase 1.3 and Phase 1.2 benchmarks (held-out, 5 alternating reps, scale) followed by the auto-generated Phase 1.1 benchmarks (storage, trajectories, 1.83M-fragment retrieval, concurrency, LongMemEval) |
| [REGRESSIONS.md](docs/REGRESSIONS.md) | Phase 1.3 and Phase 1.2 rejected experiments and negative findings, then the auto-generated Phase 1 vs Phase 1.1 performance and correctness regression matrix |
| [EXPERIMENTS.md](docs/EXPERIMENTS.md) | pre-registered hypotheses, pinned real datasets, methodology |
| [RESEARCH.md](docs/RESEARCH.md) | Phase 1.2 evidence ledger (technique → source → measurement) and expanded primary-source research (Lucene BMW, FTS5, RocksDB, SlateDB, Restic, Borg, Git, Zstd, VCDIFF, CrashMonkey, R2/S3, LongMemEval) |
| [HISTORY_TRACKER.md](docs/HISTORY_TRACKER.md) | newest-first investigation history: decisions, errors, dead ends, limitations, session handoffs |

License: AGPL-3.0.
