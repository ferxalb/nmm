# NMM — Phase 1.3 Audit (baseline `ae04bd3` = Phase 1.2 merged + Rust 2024 migration)

Audited on a 4-vCPU Xeon @ 2.3 GHz (AVX-512, no hardware perf counters), 15 GiB RAM, Linux 6.18,
ext4-class `/dev/vda`, rustc/cargo 1.99.0 (`rust-toolchain.toml`). Baseline binary
`/home/user/stores/nmm-base`, sha256 `ada6a1b7…cb31`, built from `ae04bd3` here.

## 1. Baseline state verified before changes

- Phase 1.2 is merged: `origin/main` = `ae04bd3` (`af9dae9` = Phase 1.2 PR #3, then the docs/Rust 2024
  commit). Workspace tests on the baseline: **57/57 pass** (2 `s3_real` tests skip without
  credentials, which means they did not execute).
- All 28 pinned parquet downloads match `bench-results/p1.2/datasets.json` (sha256). All 8 extracted
  scale corpora reproduce their Phase 1.2 **manifest hashes exactly** (`bench-results/p1.3/datasets-verify.txt`).
- The scale store rebuilt with the baseline binary has **exactly 5,529,677 fragments / 7,778,655
  occurrences** (Phase 1.2: same). Build log: `bench-results/p1.3/scale-build-base.jsonl`.
- The 384 ms churn p95 **reproduces**: 381–410 ms over 5 reps here (median 395.9 ms).

## 2. Defects found and fixed in Phase 1.3

Each has a regression test that **fails on `ae04bd3` and passes on the Phase 1.3 branch**. The
check is reproducible: copy the test into a worktree of `ae04bd3` and run it (both were run that
way).

| ID | Area | Defect | Consequence | Fix | Test |
|---|---|---|---|---|---|
| E1 | Index update atomicity | `Index::update` mutated the in-memory side table (keys, fragments, occurrences) before the side log was written and Tantivy committed. When a later object in the batch failed to read (e.g. a store read failing verification), `update` returned an error but the instance stayed cached with entries that existed in no log and no Tantivy commit. | The retried update found those keys/fragments "already known". It wrote occurrence records for them without the defining `T_KEY`/`T_FRAG` records and without Tantivy documents. **The fragments became unsearchable**, and after a restart the partition **could not be opened** ("side log reference out of range"). On the baseline the test sees 0 of 10 expected hits. | The failed instance is discarded from the cache and the live set (`discard_partition`). The next use reopens it from the committed log. | `failed_update_leaves_partition_consistent_with_its_log` |
| E2 | Index crash recovery | Partitions commit (`{seq, log_len}` payload) one by one before `index/meta.json` records the new global seq. After a crash, or a failure in a later partition, in between, the retry started from the old global seq and re-indexed versions the partition had already committed. | **Every occurrence was recorded twice** (baseline: 25 instead of 13). `also_in` counts were inflated and side logs grew. No wrong bytes were delivered. | Versions with `seq ≤` the partition's own committed seq are skipped. The partition payload is authoritative. | `update_after_crash_before_meta_save_does_not_duplicate_occurrences` |

## 3. Re-audit of the Phase 1.2 defects

A1–A6, S3, B-C1 and N1 (§ below): every regression test is still present and passes on the
Phase 1.3 branch (`cargo test --workspace --release`). Two of these areas changed in Phase 1.3
and were re-checked:
- **A5** (one instance per namespace): the global open lock was replaced by per-namespace
  single-flight gates. The A5 test still passes. The invariant now has one documented exception
  (INVARIANTS I-C1/I-L2): an instance discarded after a failed update may still serve in-flight
  reads, but it is never written again.
- **A6** (writer arena): unchanged.

## 4. Areas audited with no defect found

- The side-log durability order (append + fsync, then Tantivy commit with `log_len`) is correct.
  The checkpoint is derived strictly after the commit and bound to the committed prefix.
- Cross-namespace BM25 statistics and merge: unchanged. 0/1,600 union hit lists differ from the
  baseline at 5.53M fragments.

## 5. Observations (not defects, recorded for follow-up)

- `nmm search` from the CLI spends ~250 ms opening the *store* (every segment footer, Phase 0 risk
  R2) before the index is touched. That is ~40× a warm partition open. The server pays it once.
- `store.rs` is 1,987 lines. The proposed split is in ENGINEERING.md §1. It was not done.
- No hardware performance counters: cycles/IPC/cache-miss measurements of Workstream C were not
  possible (no `perf`, VM exposes no PMU). Timings only.

---

# NMM — Phase 1.2 Independent Audit of the Phase 0 / 1 / 1.1 Baseline

Baseline: `origin/main` = `0632def` (Phase 1.1 merged). Audited on a 4-vCPU Xeon (AVX-512),
15 GiB RAM, Linux 6.18, rustc 1.97.0. Baseline binary built from a pristine worktree of
`0632def` (sha256 `1b8e4df6…`). Phase 1.1's reported binary was built with a different compiler
and is not byte-comparable; all comparisons below use binaries built here.

Every defect listed has a regression test that **fails on `0632def` and passes on the Phase 1.2
branch**. Fixes are in commit `3bf4bd2` unless noted.

## 1. Correctness defects found and fixed

| ID | Area | Defect | Consequence | Fix | Test |
|---|---|---|---|---|---|
| A1 | Compaction | `prune_deleted` with `keep_versions ≥ 2` dropped the trailing tombstone but kept older versions. | **Deleted keys came back** (latest read returned an old version). | Trailing tombstone is always kept; `prune_deleted` drops the unprotected versions *before* it. | `prune_deleted_never_resurrects_a_deleted_key`; also found independently by `tests/model.rs` (seed 0, step 20). |
| A2 | Compaction | Pruning all versions of a deleted key reset its version counter; the next put reused `v1`. | Published references `nmm://ns/key?v=1` and index occurrences then denoted **different bytes** than when issued. | Same as A1 (the tombstone carries the counter). | `versions_stay_monotonic_after_prune_deleted` |
| A3 | Commit vs compaction | `Txn::commit` took its base manifest at commit time but did not re-check its dedup decisions ("chunk already stored"). A txn open across an in-process compaction published a manifest referencing chunks the compaction had dropped. | Manifest with dangling chunk references was published; process panicked after publication and the **store could not be opened**. | Under the same state snapshot that supplies the base manifest, every referenced chunk must exist (committed or in this txn); otherwise `Conflict` before publication. | `commit_across_compaction_never_publishes_dangling_chunks` |
| A4 | GC | Orphan segments were aged by **segment mtime**. After compaction, the superseded segments are old, so `compact` + `gc` deleted them immediately. | Readers holding the just-superseded manifest (within the grace window) failed with missing segments. | Segments referenced by any manifest that was current within the grace window are live; only manifests that contribute segments not otherwise live (compaction predecessors) are retained; candidate age re-checked right before each delete. | `gc_grace_counts_from_supersession_not_segment_age` |
| A5 | Index cache | LRU eviction of a namespace partition that was still in use let a **second** `NsPartition` instance open for the same namespace. | Side-log truncation by one instance under a live updater of the other; a stale cached reader served searches. | Cache keeps weak references to live instances and revives them; misses are serialized. | `p12_tests::evicted_but_held_partition_is_reused_not_reopened` |
| A6 | Indexing | Tantivy writer arena was 32 MiB **total**; Tantivy requires ≥ 15 MB **per thread**. | On hosts with > 2 cores **every index update failed**; two Phase 1.1 integration tests fail on this host and `nmm index` fails on the Phase 1.1 benchmark store. | 16 MiB per writer thread. | existing index tests (fail on baseline on ≥ 3 cores) |
| S3 | S3 backend | Ambiguous conditional-create (timeout / 409 / 412 after a retried PUT) was reconciled by comparing **payload bytes**, not writer identity, although Phase 1.1 documented `x-amz-meta-write-id`. | Two writers creating identical bytes (e.g. the same empty manifest delta) could both believe they won. | HEAD and compare `x-amz-meta-write-id`; payload comparison only when the header is absent. | `s3_emulated::ambiguous_create_checks_writer_identity_not_payload` (emulator only) |
| B-C1 | Compaction | Re-packing the live members of a partially-live group frame (and re-encoding single survivors) used the store-default zstd level, not the namespace policy level. | A grouped zstd-9 namespace in a level-3 store silently lost ratio on every compaction: 400 real trajectory directories, half deleted, compacted to 16.76 MiB vs 13.93 MiB for a fresh store of the survivors. | Re-encode at the highest policy level among the retained objects referencing the chunk. Fixed: 14.27 MiB. | `compaction_repack_keeps_the_namespace_compression_level` |
| N1 | HTTP server | `tiny_http` writes the header and a > 1 KiB body as two writes; Nagle held the body until the client's delayed ACK. | Every keep-alive search response took ~40 ms extra (HTTP p50 43.9 ms vs engine 0.6 ms). | Listener bound with `TCP_NODELAY` (commit `ca391fc`). | HTTP harness, `bench/p12/http_search.py` |

Additional tests added in Phase 1.2 (commit `f7e3397`):
- `tests/model.rs` — randomized operation sequences (put, batch, delete, snapshot, compaction
  with random retention, GC, checkpoint, reopen, pin/unpin; grouped and ungrouped policies; three
  segment sizes) checked after every step against an independent in-memory model. 400 seeds × 60
  steps pass; the baseline fails at seed 0.
- `interrupted_compaction_and_gc_at_every_io_boundary` — compaction and GC failed after each of
  the first 64 mutating I/O operations, and under disk exhaustion (`ENOSPC`): latest and snapshot
  reads stay exact and a retry converges.

## 2. Reproduction of Phase 1.1 claims

See `PHASE1.2.md` §2 for the full table with measured values. Summary of discrepancies:

- **"45/45 tests pass"** holds only on ≤ 2 cores (A6). On this 4-vCPU host the baseline fails two
  index tests.
- **"~1.6 ms overhead vs standalone Tantivy"** was measured on the `source` namespace only.
- **Dataset lineage gaps:** Phase 1.1 parquet URLs used `resolve/main` (not pinned to a revision);
  no extraction script for the SWE-smith corpus; the corpus "manifest hash" had no documented
  definition. Phase 1.2 pins revisions (`bench/p12/fetch_p12.sh`), defines the manifest hash
  (`bench/p12/dataset_manifest.py`), and reconstructs the SWE-smith corpus byte-exactly
  (`bench/p12/extract_swesmith.py`, from `tool-00000`).
- **HTTP latency:** Phase 1.1 retrieval numbers were in-process; over HTTP every keep-alive
  response paid ~40 ms (N1). No HTTP end-to-end number was reported in Phase 1.1.

## 3. Areas audited with no defect found

- Manifest commit via create-if-absent and the `gc/boundary` fence: matches both invariants of
  SlateDB RFC 0026 (see `RESEARCH.md` L1).
- Snapshot pins: pinned manifests and their segments are excluded from GC (covered by the model test).
- Index format migration: reviewed, not changed, not fault-tested in depth (open item).
- `PowerLossBackend`: barrier / torn-write / reorder simulation passes on the fixed branch.

## 4. Open items

- Real S3 / R2: **not executed.** No authorized credentials or isolated bucket were provided;
  environment credentials were not used. All S3 evidence is from the in-process emulator.
- Performance-counter profiling: the VM exposes no hardware counters; only `cpu-clock` sampling was available.
