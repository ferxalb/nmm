# NMM

Agent-native data infrastructure. NMM is a single native Rust executable that combines lossless
content-addressed storage, adaptive compression, deduplication, versioning and snapshots,
lexical/exact/metadata/temporal search, and budget-aware delivery of verifiable context to AI
agents. Deterministic storage and retrieval paths never call an LLM or an embedding model.

**Status: Phase 1.2 (Core Optimization & Independent Validation).** An independent audit found and fixed 9 defects in the Phase 1.1 baseline ([AUDIT.md](docs/AUDIT.md)); retrieval is faster with byte-identical results on held-out queries, including cross-namespace search with global BM25, measured up to 5.5M real fragments. Local filesystem backend validated (randomized model test, fault injection, SIGKILL); S3/R2 backend emulator-verified only (real bucket validation pending). Read [PHASE1.2.md](docs/PHASE1.2.md) and [BENCHMARKS.md](docs/BENCHMARKS.md) for measured results and [ARCHITECTURE.md](docs/ARCHITECTURE.md) for invariants and open risks.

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
| [PHASE1.md](docs/PHASE1.md) | Phase 1 report: cross-object ingest pipeline, grouped frames, per-namespace policies |
| [PHASE1.1.md](docs/PHASE1.1.md) | Phase 1.1 experimental report: competitive validation, per-workstream GO/PARTIAL/NO-GO verdicts, reproducibility |
| [PHASE1.2.md](docs/PHASE1.2.md) | Phase 1.2 report: audit, reproduction of Phase 1.1 claims, optimizations, 5.5M-fragment scale, per-workstream verdicts |
| [AUDIT.md](docs/AUDIT.md) | Phase 1.2 independent audit: defects found in the Phase 1.1 baseline, their tests and fixes |
| [BENCHMARKS.md](docs/BENCHMARKS.md) | Phase 1.2 benchmarks (held-out, 5 alternating reps, scale) followed by the auto-generated Phase 1.1 benchmarks (storage, trajectories, 1.83M-fragment retrieval, concurrency, LongMemEval) |
| [REGRESSIONS.md](docs/REGRESSIONS.md) | Phase 1.2 rejected experiments and negative findings, then the auto-generated Phase 1 vs Phase 1.1 performance and correctness regression matrix |
| [EXPERIMENTS.md](docs/EXPERIMENTS.md) | pre-registered hypotheses, pinned real datasets, methodology |
| [RESEARCH.md](docs/RESEARCH.md) | Phase 1.2 evidence ledger (technique → source → measurement) and expanded primary-source research (Lucene BMW, FTS5, RocksDB, SlateDB, Restic, Borg, Git, Zstd, VCDIFF, CrashMonkey, R2/S3, LongMemEval) |
| [HISTORY_TRACKER.md](docs/HISTORY_TRACKER.md) | newest-first investigation history: decisions, errors, dead ends, limitations, session handoffs |

License: AGPL-3.0.
