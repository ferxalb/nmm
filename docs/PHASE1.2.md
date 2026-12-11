# NMM — Phase 1.2: Core Optimization & Independent Validation

Branch: `claude/upbeat-wright-l19uir` (the Phase 1.2 branch), started from the verified Phase 1.1
state `0632def` (= `origin/main`). Not merged. Companion documents: `AUDIT.md` (defects),
`BENCHMARKS.md` §Phase 1.2 (numbers), `REGRESSIONS.md` (rejected experiments), `RESEARCH.md`
§Phase 1.2 (evidence ledger), `ARCHITECTURE.md` §12 (semantics changes). Raw results:
`bench-results/p1.2/`. Dataset lineage: `bench-results/p1.2/datasets.json`.

Host: 4 vCPU Xeon @ 2.3 GHz (AVX-512; no hardware perf counters), 15 GiB RAM, Linux 6.18,
rustc 1.97.0. Phase 1.1 was measured on a 2-vCPU host: absolute numbers are not comparable;
every Phase 1.2 comparison runs both binaries here.

## 1. Outcome

| Workstream | Verdict | Summary |
| --- | --- | --- |
| Audit / correctness | **GO** | 8 storage-engine/backend defects (A1–A6, S3, B-C1) and 1 server defect (N1) found in the Phase 1.1 baseline and fixed, each with a test that fails on `0632def` (AUDIT.md). Includes data resurrection after compaction, reused version numbers, a commit that could make the store unopenable, GC deleting segments under live readers, and indexing failing on > 2 cores. |
| A. Ingest / reconstruction | **PARTIAL** | No regression from the fixes (5 reps, all within variance). ≥ 1 GB/s favorable met (2.46 GB/s deduplicated re-ingest). ≥ 500 MB/s small-file met with warm input (~680 MB/s), not met cold (470 MB/s). The one optimization tried (window prefetch) was rejected. |
| B. Compression / format | **PARTIAL** | All Phase 1.1 ratios reproduced exactly except swesmith (layout-dependent; Phase 1.1 layout unrecorded). Compaction now keeps the namespace's compression level (B-C1, 15 % smaller after compaction on real data). Trained dictionaries and cross-directory grouping rejected against frozen criteria. No format change. |
| C. Retrieval | **GO** (targets partially met) | Held-out, 5 alternating reps: engine p95 1.1–1.9× faster, p99 up to 2.1×; HTTP p95 14–49× faster (TCP_NODELAY); **0 of 130,000 hit lists differ** from baseline (Phase 1.1 corpus, grouped store, 5.5M store). Cross-namespace search over 5.5M fragments: 10.7 ms HTTP p95 after parallel partition search (H-C1, 2.3×). True cross-namespace search with explicitly defined and tested global BM25. ≤ 3 ms p95 met on 3 of 4 Phase 1.1 namespaces; not on trajs_extra (3.42 ms HTTP) or the 4 MiB-grouped store. Scale: §4. |
| D. Lifecycle / failure | **GO** | Randomized reference-model test (400 × 60 clean; baseline fails at seed 0); compaction and GC interrupted at every I/O boundary and by ENOSPC; SIGKILL: 1,774 acked writes, 0 lost; 15/15 interrupted bulk puts atomic. |
| E. Remote / portability | **PARTIAL** | S3 ambiguous-create now reconciles by writer identity (emulator-tested). aarch64 Linux: 57/57 tests executed under qemu-user. Windows: compiles, not executed (wine broken here). macOS: not compiled (needs Apple SDK). **Real S3/R2: not executed** (no authorized credentials or isolated bucket). |

## 2. Reproduction of Phase 1.1 claims

| Claim | Reproduced? | Phase 1.2 measurement |
| --- | --- | --- |
| 24.86× SWE-agent grouped | yes, exact | 24.86× |
| 36.06× incremental checkpoints | yes, exact | 36.06× (80 trajectories, 1,253 snapshots, 40.4 MB) |
| 166.5× grouped repository history | yes, exact | 166.53× |
| 141.20× history (default) / 6.15× trajs default | yes, exact | 141.20× / 6.15× |
| 11.90× held-out SWE-smith | **no** | 7.23× with the per-instance layout; Phase 1.1's directory layout was not recorded (flat 11.76×, per-repo 11.96×). Same bytes; groups never cross directories. |
| 1.13M unique fragments / 1.83M occurrences | yes, exact | 1,129,792 / 1,833,589 |
| 2.24–6.09 ms warm p95 | not comparable (host) | baseline here: 1.43–4.49 ms engine text p95 (held-out); candidate 1.02–3.19 ms |
| ~1.6 ms overhead vs standalone Tantivy | partially | the claim was for `source` only; here text p95 overhead 0.10–0.54 ms, trajs_extra faster than Tantivy. Known-item comparison used unequal rules (§BENCHMARKS 1.1) |
| 2,914/2,914 byte-exact citations | yes | 2,914/2,914 |
| 45 tests pass | **no on > 2 cores** | the baseline fails 2 index tests on this 4-vCPU host (A6); 57/57 pass on the branch |
| 445 acked writes recovered, 15 PUTs atomic | yes | 1,774 acked / 0 lost; 15/15 atomic (all kills before commit) |
| 11.13 MB stripped binary | ≈ | 11.11 MB baseline (rustc 1.97), 11.23 MB candidate |
| 5.23 MiB idle RSS | no (host) | 7.2 MiB baseline, 7.1 MiB candidate |
| Real R2 integration | was UNVERIFIED | still not executed |

## 3. What changed, with evidence

Correctness (commit `3bf4bd2`, `f7e3397`, B-C1): see AUDIT.md for A1–A6, S3, N1, B-C1.

Performance (accepted only with hit-for-hit equivalence on tuning and held-out sets):

1. `TCP_NODELAY` on the server listener — keep-alive HTTP p95 44 ms → 1.3–3.4 ms.
2. Prefix-decoded, verified fragment fetch (`Store::read_fragment`) — decode stops at the last
   needed byte; delivered bytes checked against the fragment BLAKE3, fallback to whole-chunk
   content-ID verification. Verification is never skipped.
3. Cached visibility resolve (per key, epoch-tagged by store sequence) — trajs_extra resolve p99
   3.75 → 2.70 ms, max 9.7 → 3.4 ms.
4. Single-run reads on the calling thread (no thread-pool hand-off).

New capability: cross-namespace search with global BM25 (ARCHITECTURE.md §12).

Measurement fixes: capability-equivalent known-item metric; cold/warm labelling; hit-list
equivalence gate (`bench/p12/compare_hits.py`); revision-pinned datasets with a defined manifest
hash.

## 4. Scale (real fragments, no artificial duplication)

Store `scale`: 8 namespaces of real execution traces and source — Phase 1.1 corpus + nebius
shards 5–11 + SWE-smith tool shards 1–7 + SWE-Zero shards 0–9 (all revision-pinned,
`datasets.json`). 141,715 + 30,000 objects, 13.01 GiB logical, 2.52 GiB physical.
**5,529,677 unique fragments, 7,778,655 occurrences** (exact). 10M was not reached: it needs
~16 GB more JSONL than the disk allowed. Full index build of the first 4.08M fragments: 63.9 s,
1.31 GB peak RSS; incremental update adding 1.45M fragments: 26.7 s, 0.82 GB peak RSS.
Index on disk 2.73 GiB (21 % of logical).

Single-namespace held-out evaluation on the 5.5M-fragment store (seed 2, 500 queries per
namespace, 5 alternating reps, `heldout-scale/`): **0 of 80,000 hit lists differ**.

| ns | baseline engine text p95 | Phase 1.2 engine text p95 | Phase 1.2 HTTP text p95 | Phase 1.2 HTTP text p99 | beyond variance (engine p95) |
| --- | ---: | ---: | ---: | ---: | --- |
| source | 1.27 | 0.88 | 1.16 | 1.39 | yes |
| trajs | 4.83 | 2.00 | 2.30 | 3.31 | yes |
| swesmith | 2.21 | 1.87 | 2.17 | 2.77 | yes |
| trajs_extra | 5.50 | 3.87 | 4.16 | 5.58 | yes |
| nebius5_11 | 7.74 | 7.09 | 7.29 | 10.94 | no |
| swesmith1_7 | 6.49 | 5.67 | 5.93 | 8.61 | no |
| swezero | 7.69 | 6.70 | 7.00 | 10.15 | yes |
| swezero4_9 | 12.15 | 9.48 | 9.79 | 16.67 | yes |

Cross-namespace query over all 8 namespaces (5,529,677 fragments, global BM25), 800 held-out
queries (100 per corpus), 3 alternating reps (`union-hc1/`):

| | p50 | p95 | p99 |
| --- | ---: | ---: | ---: |
| sequential partitions (before H-C1), HTTP text | 7.24 ms | 24.62 ms | 36.92 ms |
| parallel partitions (H-C1), HTTP text | 3.32 ms | **10.69 ms** | 16.32 ms |

Hit lists identical between the two (0 differing, every rep).

Targets: ≤ 20 ms p95 at scale is met at 5.5M fragments, single-namespace (largest namespace, 1.45M
fragments: 9.8 ms HTTP p95) and cross-namespace (10.7 ms HTTP p95). 10M fragments not measured.

## 5. Trade-offs

- Commit now pays one hash-set lookup per referenced chunk (A3); not measurable in ingest reps.
- Tombstones of pruned keys are kept (one small record per deleted key) to keep versions
  monotonic.
- GC retains segments of manifests superseded within the grace window: space is reclaimed up
  to one grace period later than before.
- Compaction re-encodes partially-live groups at the namespace level (more CPU at zstd-9 than
  at the store default).
- Writer arena 16 MiB × threads: 64 MiB on 4 cores (was 32 MiB total).

## 6. Unresolved defects and limits

- trajs_extra and 4 MiB-grouped retrieval miss the ≤ 3 ms p95 target (index stage p99 ~3.7 ms is
  inside Tantivy; grouped fetch decodes inside 4 MiB frames).
- Concurrency above core count is pure queueing (p95 9–51 ms at 16–64 clients, 4 cores).
- Bulk-put SIGKILL test never landed after commit (no evidence for the "all visible" side from
  that test; commit-boundary faults are covered by the injection test).
- Streaming `put` (files > 16 MiB, stdin) never forms group frames.
- Index-build time on this VM varies ~70 % run to run (writeback); index timings are indicative.
- Windows tests not executed; macOS not compiled; no real S3/R2 evidence.
- Index format migration not fault-tested.
- Partition-cache misses are expensive: with `NMM_INDEX_CACHE_NS=2` and queries cycling over 8
  namespaces of the 5.5M store, p95 is 384 ms (vs 4.9 ms with the default 64-partition cache);
  each miss re-opens the Tantivy index and replays the namespace side log. Results stay identical
  (0 of 1,200 hit lists differ) and peak RSS is lower (1.0 vs 1.49 GB). The cache must cover the
  working set; a persisted side-table snapshot would remove the replay (not done).
- Not executed in Phase 1.2: MS MARCO / BEIR, Lucene and FTS5 re-runs (Phase 1.1 FTS5 results stand,
  unverified here), 10M fragments, real S3/R2.

## 7. Infrastructure blockers

- No authorized S3/R2 credentials or isolated bucket.
- No hardware performance counters in the VM (cpu-clock sampling only).
- No working wine or Apple SDK in the container.
- Disk (~50 GB free at start) limits the real-trace corpus to ~5.5M unique fragments.

## 8. Reproduce

```
bench/p12/fetch_p12.sh all 0 11            # pinned downloads (+ sha256 log)
python3 -I bench/extract-trajectories.py …  # see datasets.json for the shard → corpus mapping
python3 -I bench/p12/extract_swesmith.py …; python3 -I bench/p12/extract_swezero.py …
python3 -I bench/p12/dataset_manifest.py DIR
bench/p12/reps.sh A_BIN B_BIN STORE OUT 5 --corpus ns=DIR …   # held-out retrieval (seed 2)
python3 -I bench/p12/summarize_reps.py OUT
python3 -I bench/p12/ingest_reps.py --a A_BIN --b B_BIN --reps 5 --out OUT.json
python3 -I bench/p12/dict_vs_group.py …    # H-B1
NMM_MODEL_SEEDS=400 cargo test --release
```
