# NMM

Agent-native data infrastructure. NMM is a single native Rust executable that combines lossless
content-addressed storage, adaptive compression, deduplication, versioning and snapshots,
lexical/exact/metadata/temporal search, and budget-aware delivery of verifiable context to AI
agents. Deterministic storage and retrieval paths never call an LLM or an embedding model.

**Status: Phase 0 (research prototype).** Local filesystem backend only. Read
[BENCHMARKS.md](BENCHMARKS.md) for what is measured and [ARCHITECTURE.md](ARCHITECTURE.md) for the
invariants and known risks before relying on it.

```bash
cargo build --release
export NMM_STORE=./.nmm
./target/release/nmm init
./target/release/nmm put code ./src                       # one atomic, deduplicated, compressed commit
./target/release/nmm search code "manifest commit" --budget-tokens 2000
#   ── nmm://code/store.rs?v=1#bytes=7752-8388&root=1512…  (score 12.4, line 217)
./target/release/nmm get code store.rs --range 7752-8388   # exact bytes behind the reference
./target/release/nmm snapshot before-refactor              # O(1)
./target/release/nmm ls code --snapshot before-refactor
./target/release/nmm verify                                # decode + re-hash every chunk
./target/release/nmm stats
./target/release/nmm serve --listen 127.0.0.1:7700         # HTTP API, group commit, /metrics
```

| doc | contents |
|---|---|
| [RESEARCH.md](RESEARCH.md) | primary sources (Xet, FastCDC, BLAKE3, zstd, Tantivy, turbopuffer, SlateDB, Quickwit, object_store, SQLite testing, AgentFS, LongMemEval) and what NMM takes from or rejects in each |
| [ARCHITECTURE.md](ARCHITECTURE.md) | data model, formats, commit protocol, invariants, security, trade-offs, risks |
| [EXPERIMENTS.md](EXPERIMENTS.md) | pre-registered hypotheses, datasets (pinned), methodology |
| [BENCHMARKS.md](BENCHMARKS.md) | measured results vs baselines, ablations, GO/NO-GO |
| [DEPLOYMENT.md](DEPLOYMENT.md) | Linux deployment, endpoints, operations, Phase 1 topology |
| [PHASE1.md](PHASE1.md) | Phase 1 report: real-data benchmarks, per-workstream GO/NO-GO |
| [HISTORY_TRACKER.md](HISTORY_TRACKER.md) | investigation history: decisions, errors, dead ends, limitations, handoff (not a changelog) |

License: AGPL-3.0.
