# NMM — Phase 1.5 Audit (baseline `e8eeafa` = Phase 1.4 merged, PR #5)

## 1. Baseline verified

`cargo test --workspace --release` passed on `e8eeafa` before any change
(`bench-results/p1.5/baseline-tests.txt`). Baseline executable `nmm-base`, sha256
`409d14e9bc9da1bb452ed8d9d73212969c50c9683160588e3e3fd693eff70c25`. Datasets re-derived from
pinned downloads; 8/8 corpus manifests match Phase 1.4 (`bench-results/p1.5/datasets-verify.txt`).

## 2. Defects found and fixed

Each has a regression test that fails before the fix; the failing output is kept.

| ID | Defect | Severity | Fix | Regression test (failing evidence) |
|---|---|---|---|---|
| F15-1 (R-5) | After an ambiguous commit error the same `Store` could not commit again: its next commit conflicted on `manifest/<seq+1>` until reopen. A lost acknowledgement turned into an outage of the writer. | P0 (liveness) | publication outcome model with operation ids, in-place reconciliation (`FAILURE_MODEL.md` §4) | `reconcile.rs::same_store_commits_again_after_an_ambiguous_commit_error` (`r5-regression-on-baseline.txt`) |
| F15-2 | `LocalBackend::create_if_absent` leaked its `tmp/cia-*` file on error paths, and a failed directory fsync after the link was reported like any I/O error (the caller could treat a possibly published manifest as failed). | P1 | `RemoveOnDrop` guard; `Error::Sync` ⇒ `Indeterminate` | `local_commit_outcomes_are_classified_and_match_durable_state` (no `cia-` leftovers), `failed_directory_fsync_after_publication_is_indeterminate_never_success` |
| F15-3 (R-11) | The vendored tiny_http accept loop ended on the first `accept()` error, and `nmm serve`'s intake ended on the resulting `recv` error. One `EMFILE` during a connection flood stopped the server for good while the process stayed alive. | P0 (availability) | accept loop backs off and continues; intake never stops except on a signal | `overload.rs::descriptor_exhaustion_does_not_stop_the_server` (`r11-emfile-on-baseline.txt`) |
| F15-4 | `Store::refresh` read the state under the read lock and applied segments under the write lock. A commit installed by another thread in between was applied twice, or an older manifest was installed over a newer one: the visible state went backwards and the catalog referenced missing segments. Latent: no baseline production path called `refresh` concurrently with commits, but the API is `&self` and `Sync`, and Phase 1.5 maintenance would have. | P1 (latent corruption of the in-memory catalog; the durable store was unaffected) | monotonic refresh re-validated under the write lock; commit install guarded | `store.rs::concurrent_refresh_never_rewinds_or_corrupts_the_writer_state` (fails 3/3 with the old logic: `refresh-race-before-fix.txt`) |
| F15-5 | Phase 1.4 hashed checkpoint bodies differently under `cfg(miri)` than natively, so Miri checked a path production did not run. | P2 (assurance) | one hashing path | n/a (no behaviour change; `CONCURRENCY.md` §7.1) |
| F15-6 (R-11) | Found while hardening F15-3's test, which failed 1 of 3 runs: tiny_http split each accepted socket with `try_clone().unwrap()`. When `accept()` took the last free descriptor the clone failed with `EMFILE` and the panic ended the accept thread; the process stayed up and accepted nothing. `TaskPool` also used `thread::spawn`, which panics in the accept thread when the OS refuses a thread (found by review, not reproduced). | P0 (availability) | tiny_http patch 3: fallible split and thread start | `descriptor_exhaustion_does_not_stop_the_server` at fd limits 63 and 64 (4/4 failures without the patch: `r11-clone-emfile-before-fix.txt`) |
| F15-7 (R9-4) | `eprintln!` panics when stderr cannot be written. With the log file on the store's full disk, the writer thread panicked while logging a skipped merge; every pending and later write got 503 "writer unavailable" until a restart (887 of 1,500 requests in the first ENOSPC run). Startup panicked the same way on an unwritable stderr. | P0 (a full disk became a permanent write outage) | non-panicking `elog!` in every server thread; diagnostics in `fault.rs` and the index profiler likewise | `an_unwritable_log_does_not_stop_the_writer` (stderr on `/dev/full`; 3/3 failures before: `stderr-full-before-fix.txt`) |
| F15-8 (R-5, R-11) | Some failed PUTs carried no `X-NMM-Outcome`: 413, the intake's 503s, "shutting down", and "writer unavailable", which is really *indeterminate* (the writer may have committed before dropping the reply) but was answered 503. ENOSPC during a commit was 503 rather than 507. | P1 (a client could treat a possibly committed write as failed) | every failure path carries an outcome; dropped reply ⇒ 500 `indeterminate`; ENOSPC ⇒ 507 `aborted` | `disk_pressure.py` (0 unexplained failures in 9 runs), `connections_beyond_the_cap_…` |
| F15-9 (R-9) | With `--gc-grace-secs` below the 600 s writer lease, maintenance GC could delete the uploads of a transaction still in flight. | P1 (configuration-dependent data loss) | `serve` sets the lease to grace / 3 when the grace is short and refuses a grace under 3 s | `a_grace_period_too_short_for_any_lease_is_refused`; SIGKILL campaign at grace 6 s |

## 3. Issues found in the evidence, not in the product

- **The Phase 1.4 open-loop generator had a client-side queue.** `bench/p14/openloop.py` keeps at
  most `--concurrency` requests in flight; past saturation the excess waits inside the generator
  and the server's admission bounds are never reached. Its latency accounting from scheduled
  time is right (no coordinated omission), but "overload" there tested the client. Phase 1.5
  uses `bench/p15/openloop2.py`, which never queues in the client and accounts every request.
- **The `source` corpus depends on the lockfile and the local registry.** `bench/fetch-datasets.sh
  source` copies the crates of the *current* `Cargo.lock` that are extracted locally. Run from the
  Phase 1.5 tree it produced 18,163 files (loom, tracing and platform crates added in Phase 1.4);
  the pinned corpus (17,579 files, manifest `7b7eafb2…`) is the crate set of the `4355268`
  lockfile, rebuilt from a worktree of that commit.
- **TSan reproducer subtlety.** Joining the sending thread before `recv` creates the
  happens-before edge itself and hides the report; the reproducer must not join first.

## 4. Areas audited with no defect found

- GC liveness against merges: merged-away segments stay retained while any manifest current
  within `grace` references them (`FORMAT.md` §4); bounded GC keeps the boundary exact.
- Writer fencing with merges and compaction: both publish through the same `publish` path, so a
  concurrent commit loses with `Aborted`, never silently.
- Fault injection reachability: only `NMM_FAULT` (environment) and in-process test APIs.
- License notices of the vendored `tiny_http` (MIT/Apache-2.0 files present and unchanged).

## 5. Observations (not fixed; recorded)

- crossbeam-epoch 0.9.21: Stacked Borrows report (fixed upstream on `main` only) and two
  upstream ordering fixes not yet released (R-15, `CONCURRENCY.md` §7.2).
- `/metrics` calls `Store::stats()`, which walks the whole catalog; on the scale store this is
  O(objects) per scrape. Pre-existing; not a correctness issue.
- The HTTP error mapping for per-operation errors still uses `nmm_core::Error` kinds (400, 404,
  409, 413, 500); only the commit outcome is now structured.

# NMM — Phase 1.4 Audit (baseline `4355268` = Phase 1.3 merged, PR #4)

Host: 4 vCPU Xeon @ 2.3 GHz (no PMU), 15 GiB, Linux 6.18, ext4, rustc 1.99.0. Baseline binary
`nmm-base`, sha256 `8b83da58…7c0c`, built here from `4355268`. Scope: P0-A, the checkpoint
safety audit, plus the concurrency and resource findings of P0-B and P0-C. The plan is in
[PHASE1.4_PLAN.md](PHASE1.4_PLAN.md), the outcome in [PHASE1.4.md](PHASE1.4.md).

## 1. Baseline verified
- `origin/main` = `4355268`. All 28 pinned downloads and all 8 corpus manifests match
  (`bench-results/p1.4/datasets-verify.txt`).
- The scale store rebuilt with `nmm-base` verifies **5,529,677 fragments and 7,778,655
  occurrences**, exactly as in Phases 1.2 and 1.3. Its build timings are not usable, because
  compiles ran concurrently.

## 2. Defects found and fixed

Each confirmed defect has a regression test that **fails on `4355268` and passes on the
branch**. The tests use only APIs that exist on the baseline, and
`bench/p14/baseline_regressions.sh` runs them against both trees
(`bench-results/p1.4/baseline-regressions.txt`: baseline 0/3, candidate 3/3).

| ID | Area | Defect | Consequence | Fix | Test |
|---|---|---|---|---|---|
| F1 | Index ownership | A second `Index` on the same directory, whether in another process (`nmm search` while `nmm serve` runs) or in the same process, ran the writer's recovery on open. It truncated a side log whose last record looked torn, wrote checkpoints and created partitions. The "torn" tail can be the writer's append still in flight. | The writer's side log loses committed records while its Tantivy commit and in-memory table still reference them. Searches can then miss fragments, and the next writer open sees an inconsistent partition (the I-L2 class of damage). Delivered bytes stay hash-verified, so wrong content is never returned. | `index/WRITER.lock` (OS file lock). Only its holder is writable. Every other instance is read-only: no create, truncate, checkpoint or GC, and `update` returns `Error::ReadOnly`. `nmm index --rebuild` refuses to run while another writer holds the lock. | `non_writer_instance_never_truncates_an_in_flight_side_log`, `non_writer_instance_never_writes_checkpoints` |
| F2 | Checkpoint publication | A crash between creating `frags.ckpt.<pid>.<n>.tmp` and renaming it left the temporary file forever. Nothing removed leftovers. | Unbounded disk leak, at up to one checkpoint-sized file per crash. | The writer's generation GC removes temporary files, superseded generations and rejected files after load and after each publication (I-IX6). | `writer_removes_temporary_checkpoint_leftovers_after_a_crash` |

**H1 (found by the P1-C open-loop runs, after the table above was frozen).** This defect is
in a dependency, so `baseline_regressions.sh` does not cover it. Its test runs the `nmm`
binary.

| ID | Area | Defect | Consequence | Fix | Test |
|---|---|---|---|---|---|
| H1 | HTTP connection handling (`tiny_http` 0.12.0, the latest release) | `TaskPool::spawn` queued a new connection task whenever any pool thread was counted as waiting. A thread already woken for an earlier task still counts until it takes that task, so a burst of new connections queued more tasks than there were threads. Each task is a whole keep-alive connection. | A connection's requests were not read until another connection closed. In P1-C, single requests took 29.8–30.0 s (the run length) at 50–75 % load while p99.9 was ≤ 55 ms. On a fresh server, a burst of 8–128 connections stranded some of them in 14 of 80 rounds (`bench-results/p1.4/h1-conn-burst.txt`). It amounts to a client-visible stall, and it is a denial-of-service lever: held-open connections starve new ones. | Vendored `third_party/tiny_http` with one changed rule: queue only while waiting threads > queued tasks, otherwise start a thread (`third_party/README.md`). 0 stranded in 80 rounds after the fix. | `crates/nmm-cli/tests/http_conn_burst.rs` (fails before the fix: 4 of 8 stranded; passes 10/10 after) |

## 3. Issues found by analysis and fixed by construction

These were not reproduced as failures on this host. The evidence column says why.

| ID | Issue | Fix | Evidence |
|---|---|---|---|
| F3 | Publication by `rename` over `frags.ckpt` while readers had it mapped. On Windows, a rename over a mapped file fails, so checkpoint refresh would silently stop and replay cost would grow. On POSIX it is safe. | Every publication creates a fresh generation name. No mapped file is ever renamed over (I-IX2). | [mem], from Windows file semantics. Windows was cross-compiled only, not executed (PORTABILITY.md). |
| F4 | The `unsafe` mmap SAFETY comment claimed more than NMM enforces. A checkpoint truncated by an *external* process gives SIGBUS. | The comment and I-IX2 now limit the claim to NMM's own writers. `NMM_INDEX_NO_MMAP=1` (heap copy) is the documented mitigation. | R14-1 (memmap2 docs). |
| F5 | Replay of the uncovered side-log tail read the whole tail into one `Vec`: memory proportional to the log, for example after a corrupt checkpoint. | `replay_stream` reads 4 MiB pieces, carrying at most one record (64 KiB). | `side_log` fuzz target (streaming equals one-shot). |
| F7 | HTTP intake: `tiny_http` accepts connections without bound, and each worker served whatever was queued, however old. | A bounded intake queue (`--queue-depth`) and a queueing deadline (`--deadline-ms`) give 503 with `Retry-After`. H4 was only half right: the channel to the committer was already bounded structurally, because each producer blocks on its reply. | `serve` metrics; P1-C overload runs. |

## 4. Areas audited with no defect found
- **Checkpoint parser and side-log replay.** No crash, no out-of-bounds access and no
  divergence between the streaming and one-shot paths across the fuzz campaign (PHASE1.4.md
  §C4 has exec counts), nor in the mutation test `checkpoint_parser_survives_mutations`.
- **Store commit under SIGKILL** at 7 store and backend boundaries plus 7 index boundaries.
  Over 95,115 acknowledged PUTs there were 0 lost acknowledged writes and 0 verify errors before
  or after GC (FAILURE_MODEL.md §3).
- **Reference models with faults at commit boundaries.** These are the store model (about 1 in 6
  commits faulted) and the index model with a fresh-rebuild oracle. See PHASE1.4.md §C1 for seed
  counts.
- **Cache single flight, revive, budget conservation and discard race.** Loom found no
  violation, and each model was shown to fail under a targeted mutation (`loom.txt`).

## 5. Observations (not fixed; recorded for follow-up)
- **O1 (performance).** A search on a namespace where *no indexed fragment is visible*, for
  example after every key was deleted, makes the candidate loop widen `limit` until the
  posting lists are exhausted. It is correct but O(matches). Found while building the B3
  replica sweep (PHASE1.4_PLAN.md M3): 8.2 ms p50 against 0.6 ms. Possible fix: stop once the
  partition's visible-key set is empty, or cap the widening. Risk register R-P1.
- **O2 (liveness).** After an ambiguous commit error (for example an EIO at
  `store.commit.after_manifest`), the same `Store` instance keeps conflicting until it is
  reopened (FAILURE_MODEL.md R-5). This is safe, but needs an operator restart or a client
  retry against a new instance.
- **O3 (resources).** Tantivy reader heap and segment mmaps are not charged in bytes, only
  bounded by `max_open` (RESOURCE_MODEL.md R-B1 and R-B2).
- **O4 (disk).** `serve` never runs GC, and every commit writes a full JSON manifest (the known
  limit R1 in ARCHITECTURE.md). On the scale store a manifest is about 0.75–1.5 MB, so the
  P1-C run (a 2 % PUT mix, about 16,700 group commits in 18 minutes) left about 15 GB of
  superseded manifests. A second run filled the disk, and PUTs failed with 500. `nmm gc
  --keep-manifests 2` brought the store from 18 GB to 5.7 GB in 79 s. Disk use therefore grows
  without bound under sustained writes unless an operator schedules `gc`. Risk register R-9.
- **O5 (overload).** With at most 128 client connections, the server's intake queue (depth 256)
  never filled in P1-C. It peaked at 124, so no request got a 503 even at 200 % of capacity,
  and the backlog built up as client-side delay instead (PHASE1.4.md §P1-C). The queue bounds
  memory, but load shedding only starts once more requests are in flight than the queue
  depth.

---

# NMM — Phase 1.3 Audit (baseline `ae04bd3` = Phase 1.2 merged + Rust 2024 migration)

Audited on a 4-vCPU Xeon @ 2.3 GHz (AVX-512, no hardware perf counters), 15 GiB RAM, Linux 6.18,
ext4 `/dev/vda`, rustc/cargo 1.99.0 (`rust-toolchain.toml`). Baseline binary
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
