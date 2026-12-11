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
