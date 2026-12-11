# NMM — Phase 1.3: Precision Engineering & Native Core Optimization

Branch: `claude/festive-franklin-fpf2dl`. The brief asked for a branch named `phase-1.3`, but
this session may push only to its assigned branch. Started from `ae04bd3` = `origin/main`
(Phase 1.2 merged as `af9dae9`, then the Rust 2024 / docs commit). **Not merged.**

Companion documents: [INVARIANTS.md](INVARIANTS.md), [ENGINEERING.md](ENGINEERING.md),
[NATIVE_KERNELS.md](NATIVE_KERNELS.md), [AUDIT.md](AUDIT.md) §Phase 1.3,
[RESEARCH.md](RESEARCH.md) §Phase 1.3, [BENCHMARKS.md](BENCHMARKS.md) §Phase 1.3,
[REGRESSIONS.md](REGRESSIONS.md) §Phase 1.3, [PORTABILITY.md](PORTABILITY.md),
[ARCHITECTURE.md](ARCHITECTURE.md) §13. Raw artifacts: `bench-results/p1.3/`.

Host: 4 vCPU Xeon @ 2.3 GHz (AVX-512, no PMU), 15 GiB, Linux 6.18, ext4, rustc 1.99.0.

## 1. Outcome

| Workstream | Verdict | Summary |
|---|---|---|
| Baseline freeze / reproduction | **GO** | 57/57 baseline tests pass. All 28 downloads and all 8 corpus manifests match Phase 1.2 exactly. The scale store reproduces 5,529,677 fragments / 7,778,655 occurrences exactly. Churn p95 reproduces at 381–410 ms (Phase 1.2: 384 ms). |
| A. Architecture & modularity | **PARTIAL** | The side table was extracted into `side.rs` with an accessor-only interface. `update` was split into `update_partition` with explicit failure handling. Opens are single-flight per namespace. Responsibility, ownership and lifecycle are documented (ENGINEERING.md), and invariants are catalogued (INVARIANTS.md). **Not done:** the proposed split of `store.rs` (1,987 lines) and shared hit delivery for single- and multi-namespace search. No defect motivated them, and the brief forbids rewrites without evidence. |
| B. Cache-churn latency | **GO** | Side-table checkpoints (immutable, mmapped, bound to the log) replace full side-log replay. Churn p95 went from **395.9 to 8.98 ms (44×, 5 alternating reps, disjoint ranges)**, peak RSS from 1,007 to 241 MiB, with 0 differing hit lists. Partition open went from 64–440 ms to 1.2–3.9 ms warm and 8–15 ms cold. All four distributions at cache 2 have p95 ≤ 9.7 ms (baseline 358–373 ms). Hot path is unchanged or faster. Not done: byte-weighted capacity, admission policy (shown unnecessary at the current miss cost). |
| C. Native acceleration | **NO-GO (by evidence)** | No PMU and no `perf`, so profiling used wall-time instrumentation only. After B, no compute loop dominates. The one candidate (K1, blocked offset scan) was −50 % in isolation but within noise end-to-end, so it was rejected. Existing native code (BLAKE3 SIMD, zstd C) stays. No foreign code was added. |
| D. Storage & I/O | **NO-GO (not executed)** | Not worked on this session. One finding: worker-local zstd contexts already exist (`codec.rs`). Ingest and reconstruction targets were not re-measured. |
| E. Correctness & stability | **GO (scope-limited)** | Two baseline defects (E1, E2) were found and fixed, each with a test that fails on `ae04bd3`. New differential test (checkpoint vs flat model, 40 seeds × 6 rounds), corruption/binding tests, 100k-mutation parser fuzz, storage model at 400 seeds. **Not done:** Loom models, cargo-fuzz (needs nightly), Miri, sanitizers on native paths (no new native code), ENOSPC/fsync-failure injection for checkpoint writes (a failure there only skips the checkpoint, by design and code inspection, not by test). |
| F. Retrieval precision & scale | **PARTIAL** | Ranking and citations are identical to Phase 1.2: 0/24,000 single-namespace lists over 5 reps and 0/1,600 union lists. Warm p95 0.74–8.7 ms per namespace. Global p95 is 10.1 ms (refs) and 10.3 ms (text) at 5.53M fragments, 1 rep, so the ≤ 10 ms target sits at the boundary. **Not done:** 10M fragments, MS MARCO/BEIR, competitive engines, open-loop overload, concurrency under updates. |
| G. Remote & portability | **PARTIAL** | Native Linux x86_64 64/64. aarch64 Linux 64/64 under qemu-user (emulated). A pre-AVX CPU (Westmere, emulated) runs init/put/search/verify. Windows x86_64 compiles, not executed. macOS and Windows ARM64 do not compile here (C SDKs). **Real S3/R2: not executed** (no authorized credentials or isolated bucket; environment credentials not used). |

## 2. What changed

1. **`nmm-index/src/side.rs` (new).** Two-generation side table, checkpoint format v1, validation,
   log binding, checkpoint policy, differential and corruption tests, mutation fuzz.
2. **`nmm-index/src/lib.rs`.**
   - Partitions load checkpoint + tail and migrate on first open.
   - Single-flight per-namespace opens; victims are dropped outside the cache lock.
   - `update_partition`: checkpoint written under the read lock, and the failed instance is discarded (E1).
   - Versions the partition already committed are skipped (E2).
   - Cache statistics (opens, replay bytes, heap/mapped bytes), `verify_checkpoints`, open profiling (`NMM_INDEX_PROFILE_OPEN`).
   - Kill switches: `NMM_INDEX_CKPT=0`, `NMM_INDEX_NO_MMAP=1`.
3. **`nmm-cli/src/serve.rs`.** Cache counters in `/v1/stats` and `/metrics`.
4. **Bench tooling.** `bench/p13_build_scale.sh`, `p13_churn_reps.sh`, `p13_summarize_churn.py`,
   `p13_cache_dist.py`, `p13_validate.sh`, `p13_portability.sh`.

Formats: the store is unchanged. The index format number is unchanged. `frags.ckpt` is an optional
derived file that older binaries ignore (ARCHITECTURE §13). Migration means writing a checkpoint
on first open; it was measured (≤ 1.03 s per namespace, once) and is reversible by deleting the
files.

## 3. Engineering-law checks

- **Correctness before performance.** Every performance change was gated on hit-list identity
  against the baseline, at 0 differences throughout. E1 and E2 were fixed before any latency
  claims were made.
- **Bounded resources.**
  - Replay ≤ max(4 MiB, ¼ log) per open.
  - Anonymous side-table memory per cached partition ≤ delta (≤ 4 MiB of log) + 8 B per key. Measured at 0.27–0.94 MB total.
  - Checkpoint write memory is O(F) u32 arrays plus a 1 MiB buffer.
  - No unbounded queues were added.
- **Checked arithmetic.** Every checkpoint layout computation uses `checked_*`. The u32 numbering
  limits are validated on write and read.
- **Unsafe.** One new block (`Mmap::map`), with its contract documented (ENGINEERING §4).
- **No thresholds tuned after results.** The K1 gate was fixed in advance, and K1 was rejected.

## 4. Open items and next steps

1. 10M-fragment scale. Disk is no longer the blocker: 30 GB remain free. Ingest the next
   SWE-Zero shards (train-00010…) and re-run B3/B4 and the union query.
2. Global p95 ≤ 10 ms: profile `search_multi`. The candidates are per-partition `QueryParser`
   construction and the merge re-query.
3. Open-loop load tests with a fixed arrival rate, reporting latency under overload.
4. Workstream D, entirely: measure cold small-file ingest (Phase 1.2: 470 MB/s) and sequential
   reconstruction against the ≥ 2 GB/s goal.
5. `store.rs` split (ENGINEERING §1). Loom model of the per-namespace gate and revive logic.
6. Real S3/R2 with authorized, isolated credentials. Windows execution on real hardware.

## 5. Reproduce

```
bench/p12/fetch_p12.sh nebius 0 11; bench/p12/fetch_p12.sh swesmith 0 7; bench/p12/fetch_p12.sh swezero 0 9
# extraction: see bench-results/p1.2/datasets.json (shard → corpus); bench/fetch-datasets.sh source
bench/p13_build_scale.sh BASE_BIN STORE bench-results/p1.3/scale-build-base.jsonl
bench/p13_churn_reps.sh BASE_BIN CAND_BIN STORE OUT 5 && python3 -I bench/p13_summarize_churn.py OUT
bench/p13_validate.sh BASE_BIN CAND_BIN STORE OUT       # cold opens, equivalence, distributions
bench/p12/reps.sh BASE_BIN CAND_BIN STORE OUT 5 --queries 300 --corpus ns=DIR …
bench/p13_portability.sh
NMM_FUZZ_ITERS=100000 cargo test --release -p nmm-index --lib checkpoint_parser_survives -- --nocapture
NMM_MODEL_SEEDS=400 cargo test --release -p nmm-core --test model
```
