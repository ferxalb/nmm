# NMM — Failure model (Phase 1.4)

This document covers what can fail, what NMM guarantees when it does, and which test exercises
each case. Evidence classes are kept apart, as the brief requires:
- **[local]**: real local filesystem, in-process.
- **[proc]**: real process killed with SIGKILL.
- **[sim-pl]**: simulated power loss (`PowerLossBackend`).
- **[emu]**: S3 emulator.
- **[cloud]**: real S3/R2. None this phase: **BLOCKED**, because no credentials were provided.
- **[phys]**: physical power loss. None: **NOT-RUN**.

## 1. Fault points (`nmm_core::fault`)

Named boundaries are compiled into release builds. With nothing configured, a call costs
one atomic load. They are configured in one of two ways:
- `NMM_FAULT=point@n=action[,…]`, process-wide, for real-process tests. Actions:
  - `kill`: SIGKILL;
  - `err`: ENOSPC;
  - `eio`: EIO;
  - `delay<ms>` *(Phase 1 closure)*: sleep, then continue; a stalled device, used to hold the
    writer at a boundary (for example to force several PUTs into one group commit).
- `fault::scoped(rules, || …)`, thread-scoped, for in-process tests.

| Point | Where | State at that instant |
|---|---|---|
| `store.txn.stage_chunk` *(closure)* | `Txn::put`, before each new chunk frame is appended to the transaction's open segment | earlier frames staged; an error here fails the put **after staging began**, so the transaction is poisoned (S-T1) |
| `store.commit.before_manifest` | `Txn::commit`, after segments are durable | segments durable, unreferenced |
| `backend.create_if_absent.before_sync` | local manifest/pin/checkpoint create: temporary written, not fsynced | nothing published |
| `backend.create_if_absent.before_link` | temporary durable, not linked | nothing published |
| `backend.create_if_absent.after_link` | **manifest published**; directory not yet fsynced | published, durable on journaling FS after the dir fsync; *ambiguous to the caller* |
| `store.commit.after_manifest` | published and durable; GC-boundary check and in-memory apply pending | published; caller sees an error ⇒ *ambiguous* |
| `backend.put_file.before_rename` / `after_rename` | segment upload (local rename) | segment not yet visible / visible but unreferenced |
| `backend.create_if_absent.sync_dir` *(1.5)* | local create: linked, directory fsync about to run (an injected error here is a failed fsync, `Error::Sync`) | published; durability of the link unproven ⇒ `Indeterminate` |
| `store.merge.before_upload` *(1.5)* | merge output written to a temporary, not uploaded | nothing visible |
| `store.merge.before_manifest` *(1.5)* | merged segment durable, unreferenced | nothing published (orphan reclaimed after `grace`) |
| `store.gc.delete_segment` *(1.5)* | GC is about to delete one unreferenced segment older than `grace` (once per delete) | the segments deleted so far are gone and the rest remain; nothing reachable is touched; the next GC run continues |
| `store.gc.delete_manifest` *(1.5)* | GC boundary written; GC is about to delete one superseded manifest (once per delete) | superseded manifests partly deleted, oldest first; the boundary already fences stale writers |
| `index.update.before_log_sync` | side-log records written, not fsynced | Tantivy not committed |
| `index.update.after_log_sync` | side-log records durable | Tantivy not committed (exactly the F1 window) |
| `index.update.after_commit` | Tantivy committed with `{seq, log_len}` | `meta.json` not yet updated (the E2 window) |
| `index.ckpt.create` | before the temporary checkpoint is created | — |
| `index.ckpt.before_sync` | temporary written, not fsynced | — |
| `index.ckpt.before_rename` | temporary durable and read-only | not published |
| `index.ckpt.after_rename` | generation **published**; directory fsync, rebase and GC pending | published, unknown to the writer |

## 2. Guarantees per failure class

| Failure | Guarantee | Evidence |
|---|---|---|
| Crash (SIGKILL) at any store boundary | Every acknowledged write survives, byte-exact. A commit is all-or-nothing. The store reopens and deep-verifies clean. | [proc] `bench/p14/sigkill_points.py` (§3); [sim-pl] `power_loss.rs`; Phase 0 `bench/crash_test.py` |
| I/O error (EIO/ENOSPC) at any store commit boundary | *(1.5)* `commit` returns `Ok` (published and durable, possibly after reconciliation), `Aborted` (never published) or `Indeterminate` (§4); segment-upload errors before the publication attempt are plain `Io` errors and mean "not published". The store shows the transaction completely or not at all. | [local] `tests/model.rs` (fault-injected commits, 10,000 seeds; the outcome is checked against a fresh open), `reconcile.rs` |
| The same `Store` instance after an ambiguous commit error | *(1.5, R-5 closed)* Self-healing: the outcome is reconciled against `manifest/<seq>` and the operation id, the in-memory state adopts the published state, and the next `begin()` works without a reopen. Phase 1.4 behaviour (next commit failed with `Conflict` until reopen) is the regression test `same_store_commits_again_after_an_ambiguous_commit_error`. | [local] `reconcile.rs`, `model.rs` (no reopen after failures since 1.5) |
| Crash or I/O error at any index update boundary | The update fails or the process dies. The committed side-log prefix and Tantivy state stay consistent: the uncommitted log tail is truncated by the next *writer* open. A retry converges to the same hits as a fresh rebuild, without duplicate occurrences (E1, E2). | [local] `lifecycle.rs::index_update_faults_at_every_boundary_converge_on_retry`, `model_index.rs`; [proc] §3 |
| I/O error or crash during checkpoint creation | It never fails an update and never changes results. The authoritative log is untouched, because checkpoint code only reads it. Leftover temporaries are removed by the next writer open. A generation published without the writer knowing is valid and is used on the next open. | [local] `lifecycle.rs::checkpoint_publication_faults_never_harm_the_log_or_results`, `regressions_p14.rs::writer_removes_temporary_checkpoint_leftovers_after_a_crash` |
| Corrupt, stale, foreign or incompatible checkpoint | It is rejected by header checksum, structure checks, name/header `log_len` identity, or the log-tail binding, and the log is replayed. In a writer, the rejected file is deleted and replaced, so it costs **one** full replay. At most 3 candidates are validated per open. Body corruption that passes the structural checks can yield wrong *candidates*, never out-of-bounds access and never unverified bytes. Delivered text is checked against the fragment hash (S-B1). `Index::verify_checkpoints` checks bodies. | [local] `side.rs` tests, `lifecycle.rs::corrupt_generation_costs_one_full_replay_then_is_replaced`, fuzz target `checkpoint` |
| Corrupt side log (bit flip inside the committed prefix) | The open fails with `Error::Corrupt` for that namespace. Other namespaces are unaffected. The index is derived: `nmm index --rebuild`. Replay memory stays bounded on corrupt input (4 MiB pieces, records ≤ 64 KiB). | fuzz target `side_log` |
| External mutation of a mapped checkpoint (truncate or rewrite in place) | **Not protected** (U1): it can raise SIGBUS or yield changed bytes, but never unverified *delivered* text. Mitigation: `NMM_INDEX_NO_MMAP=1`. | qualified, not tested |
| Two processes on one index | One writer (`WRITER.lock`). Every other instance is read-only and never modifies the directory (F1). | `regressions_p14.rs` (fail on `4355268`), `lifecycle.rs::concurrent_publication_eviction_and_foreign_readers_are_safe` |
| Resource exhaustion (cache budget) | An open that cannot fit after evicting unpinned partitions waits up to 100 ms for pinned partitions to be released, and is then refused (`Error::Busy`, HTTP 503 + `Retry-After`). Nothing is admitted over budget. | `lifecycle.rs::cache_byte_budget_rejects_instead_of_exceeding_and_recovers`, Loom models, B3 sweep |
| HTTP overload | Admission is bounded: queue of `--queue-depth`, then an immediate 503. A request that waited longer than `--deadline-ms` gets 503 without being executed. The server recovers when load falls. | P1-C open-loop results ([BENCHMARKS.md](BENCHMARKS.md) §Phase 1.4) |
| Stale writer / expired lease (remote) | A writer behind the GC boundary is not acknowledged (S-D3). Lease expiry aborts the commit before publication. | [emu] `s3_emulated.rs`, `store.rs` tests |
| Lost response / ambiguous remote create | Reconciled through `x-amz-meta-write-id` (R2's documented guidance) inside `S3Backend::create_if_absent`; *(1.5)* if that is still ambiguous, `Store::publish` reconciles on `op` (§4). | [emu] `s3_emulated.rs` (Phase 1.2 fix); [sim] `reconcile.rs` remote modes |
| Connection flood / descriptor exhaustion *(1.5)* | The listener keeps accepting after `EMFILE`/`ENFILE` (back-off up to 1 s); connections beyond `--max-connections` get 503 + `Retry-After`; idle sockets close after `--io-timeout-ms`. | `overload.rs` (EMFILE test fails on the baseline) |
| Storage exhaustion *(1.5)* | Writes are refused with 507 (`X-NMM-Outcome: rejected`) below `--min-free-bytes` or above `--max-store-bytes`; reads, GC and merges (if they have room) continue. An ENOSPC inside a commit is an ordinary pre-publication error (`Aborted`/`Io`) or, after the link, `Indeterminate`. | `overload.rs::writes_beyond_the_storage_budget_get_507_and_reads_keep_working`, `model.rs` (`err` = ENOSPC at every point) |

## 3. Real-process SIGKILL campaign (gate C6)

`bench/p14/sigkill_points.py` runs `nmm serve` with `NMM_FAULT=<point>@<n>=kill` while 4
client threads PUT documents into 3 namespaces × 200 keys. The server's background indexer
updates the index as the PUTs commit. The fault point kills the process with SIGKILL at the
`n`-th time the instrumented boundary is reached (n ∈ {1, 3, 10}; the kill window is 60 s). The
harness then:

1. restarts the server;
2. checks that every acknowledged PUT is present byte for byte;
3. checks that the restarted index catches up, and searches the unique token of 25 sampled
   acknowledged documents;
4. stops the server and runs `nmm verify` (deep);
5. runs `nmm gc --grace-secs 0 --keep-manifests 4`, with the server stopped so the zero grace
   period cannot race a writer, then runs `nmm verify` again.

The store and the acknowledgement state carry over from point to point, so later points start
from post-crash, post-GC state.

**Ambiguous outcomes are not losses.** A PUT whose response never arrived (the process was
killed) may or may not be durable. The harness keeps, per key, the set of bodies sent after the
last acknowledgement (one in-flight PUT per key, so acknowledgement order is commit order).
After a restart, the key must hold the last acknowledged body or one of those later bodies,
which the harness then adopts (`ambiguous_durable`). Anything else counts as `lost_acked`.

**Harness defect found and fixed during the campaign.** The first version stored only the last
acknowledged hash per key. It reported 2–5 "lost" writes per point from
`store.commit.after_manifest` on. In every case the key held a *later, unacknowledged* body that
had become durable when the kill landed after manifest publication. That is a correct outcome,
not a lost write. The corrected harness classifies these as `ambiguous_durable`. Both runs are
kept: `bench-results/p1.4/correctness/sigkill-main.log` is the corrected run, and the defect is
described in PHASE1.4.md §C6.

### Results (binary a39641d7…, tree of 703aee5; `sigkill-main.json`)

| | |
|---|---|
| Points × hits | 14 × {1, 3, 10} = 42 runs |
| Kills that landed at the point | 37 / 42 |
| Acknowledged PUTs across all runs | 95,115 |
| Lost acknowledged writes | **0** |
| Ambiguous writes that became durable | 10 (all at points after publication: `create_if_absent.after_link`, `commit.after_manifest`, and later index and checkpoint points that follow a published commit) |
| `verify` errors (before / after GC) | 0 / 0 |
| Index caught up after restart; sampled tokens found | 42 / 42; 0 missing |

The 5 kills that did not land were all late checkpoint hits:
- `index.ckpt.before_sync`@10;
- `index.ckpt.before_rename`@3 and @10;
- `index.ckpt.after_rename`@1 and @10.

The checkpoint cadence slows as the log grows (I-IX4: a tail of at least ¼ of the log or
4 MiB), and the store is shared across points. A supplementary run that starts every
checkpoint point from an empty store (`--fresh-store-per-point --points index.ckpt.*`, hits
{1, 3, 10}, binary `74aac07b`) is in `sigkill-ckpt.json.gz` (PHASE1.4.md §C6). Results:
- **12/12 kills landed**, so every targeted (point, hit) of the campaign has now been killed;
- 42,701 acknowledged PUTs, 0 lost;
- 4 unacknowledged writes durable (ambiguous), all at `index.ckpt.after_rename`;
- 0 verify errors before and after GC;
- the index caught up in all 12 runs.

What this campaign does not cover:
- power loss (no page-cache loss: SIGKILL keeps the kernel's dirty pages). That is covered only
  by the simulated power-loss backend (`[sim-pl]`).
- kills inside Tantivy's own commit, other than at the three `index.update.*` points;
- concurrent kills of several processes.

## 4. Publication outcomes (Phase 1.5, R-5)

Every publication (commit, compaction, merge) ends in exactly one of three outcomes:

| Outcome | Meaning | Caller action | HTTP (`nmm serve`) |
|---|---|---|---|
| `Ok` | published, durable, not behind the GC boundary | none | 200 |
| `Aborted` | never published, and never will be (create returned "exists": another writer's manifest; or the create provably did not land and the backend settles on return; or the GC boundary passed it) | retry as a new operation is safe | 503 + `Retry-After: 1`, `X-NMM-Outcome: aborted` (409 for `Conflict` = lease/lock lost) |
| `Indeterminate` | may be published; the store could not decide (remote unreachable, lease expired with the create unobserved, or a durability barrier failed after the link) | read back before retrying; the store refuses new transactions until `reconcile()` decides (automatic in `begin()` and in serve maintenance) | 500, `X-NMM-Outcome: indeterminate` |

How the decision is made (`outcome::decide`, pure; `Store::reconcile_publication`, I/O):

1. Issue the conditional create of `manifest/<seq>` with the operation's `op` id embedded.
2. `Ok(true)` → confirm against the GC boundary (`confirm_fence`, up to 3 reads; a boundary at or
   past `seq` ⇒ `Aborted`; unreadable ⇒ `Indeterminate`).
3. `Ok(false)` → `Aborted` (the key existed before the request; keys are immutable).
4. `Err` → observe `manifest/<seq>`:
   - ours (same `op`) → make it durable (`sync_key`) and confirm the fence → `Ok`;
   - theirs (another `op`) → `Aborted`, and the store adopts the published state;
   - absent and the backend settles on return (local filesystem) → `Aborted`;
   - absent on a remote backend → re-drive the **identical** conditional create once while the
     writer lease holds (R2: a 404 is not final against an in-flight PUT; If-None-Match makes the
     re-drive safe), else `Indeterminate`. A negative remote read is never taken as an abort;
   - unreadable → `Indeterminate`.

A failed `fsync` of the directory after the link (`Error::Sync`) is `Indeterminate` even when the
manifest reads back as ours: after a failed fsync, a later successful fsync proves nothing
(fsyncgate), so the store does not claim durability it cannot prove. It continues from the
published state without blocking new transactions.

Counters: `Store::reconcile_stats()` and `/metrics` `nmm_reconcile_*`.

## 5. Disk pressure and failed I/O in a live server (Phase 1.5, R9-4 / V3)

Harness: `bench/p15/disk_pressure.py`. Four clients PUT incompressible objects into a running
`nmm serve`. Maintenance is aggressive: merges after 4 commits, GC every second with a 3 s
grace. The free-space reserve is off (`--min-free-bytes 0`), so the filesystem itself refuses
the writes. The server's log is on the same filesystem. After the load and a recovery phase
(40 PUTs once the grace period has passed), a fresh server reads back every acknowledged PUT by
sha256. Then come `nmm verify` (deep), `nmm gc --grace-secs 0` and `nmm verify` again. Binary at
`4907c42`.

| Run | Responses | Recovery | Lost acked | Partial | Unexplained | verify / after gc |
|---|---|---|---|---|---|---|
| real ENOSPC, 40 MiB tmpfs, 1,500 × 64 KiB | 350 × 200, 1,150 × 507 `aborted` | 40/40 × 200 | 0 | 0 | 0 | clean / clean |
| EIO at `create_if_absent.before_sync` (commit fsync) | 399 × 200, 1 × 503 `aborted` | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `create_if_absent.sync_dir` (directory fsync after link) | 399 × 200, 1 × 500 `indeterminate` | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `put_file.before_rename` (segment upload) | 398 × 200, 2 × 503 `aborted` | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.commit.after_manifest` (published, then error) | 400 × 200 (reconciled as committed) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.merge.before_upload` | 400 × 200 | 40/40 | 0 | 0 | 0 | clean / clean |
| ENOSPC at `store.merge.before_manifest` | 400 × 200 | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.gc.delete_segment` | 400 × 200 | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.gc.delete_manifest` | 400 × 200 | 40/40 | 0 | 0 | 0 | clean / clean |

Every injected fault fired: each merge and GC case logged its error and counted one
maintenance error. Raw results: `bench-results/p1.5/disk/enospc-real.json`, `faults.jsonl`.

**Rerun on the final candidate** (`90e446c`, `nmm-final` sha256 `32671442…7632`, after the
outcome-header change), `bench-results/p1.5/disk-final/`:

| Run | Responses | Recovery | Lost acked | Partial | Unexplained | verify / after gc |
|---|---|---|---|---|---|---|
| real ENOSPC, 40 MiB tmpfs, 1,500 × 64 KiB | 326 × 200, 1,174 × 507 `aborted` | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `create_if_absent.before_sync` | 398 × 200, 2 × 503 `aborted` (reconciled aborted) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `create_if_absent.sync_dir` | 397 × 200, 3 × 500 `indeterminate` (1 publication unproven, then decided) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `put_file.before_rename` | 399 × 200, 1 × 503 `aborted` | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.commit.after_manifest` | 400 × 200 (reconciled committed) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.merge.before_upload` | 400 × 200 (1 maintenance error) | 40/40 | 0 | 0 | 0 | clean / clean |
| error at `store.merge.before_manifest` | 400 × 200 (1 maintenance error) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.gc.delete_segment` | 400 × 200 (1 maintenance error) | 40/40 | 0 | 0 | 0 | clean / clean |
| EIO at `store.gc.delete_manifest` | 400 × 200 (1 maintenance error) | 40/40 | 0 | 0 | 0 | clean / clean |

In the real-ENOSPC run, `verify` printed "checkpoint ignored, scanning segment footers:
checkpoint does not describe a prefix of the manifest" before reporting OK. Verification falls
back to scanning and stays correct. The cause, probably merges rewriting the segment list under
an older checkpoint, was not investigated (risk R-21).

The first real-ENOSPC run found AUDIT F15-7. The writer thread panicked in `eprintln!` because
the log file was on the full disk, and 887 later requests got "writer unavailable". The second
run, after the `elog!` fix, also answered ENOSPC with 503; the third, after the 507 mapping
(F15-8), is the row above.

**Limits.** tmpfs does not implement fsync, so the ENOSPC run tests space exhaustion, not
barrier failures. Barrier failures are tested by injection (the `sync`/`sync_dir` rows, and the
model). Neither tests a disk that lies about flushes.

## 6. Failed operations inside a group commit (Phase 1 closure, D1, S-T1)

| Failure | Before (`87ecf72` and earlier) | Now |
|---|---|---|
| A PUT fails before staging (invalid key, a DELETE of a missing key) | reported; the group continues | unchanged |
| A PUT fails after staging began: I/O error or ENOSPC on a frame append, or a segment sealed mid-PUT that cannot be published (`put_file`) | reported, **and the group committed anyway**. A later PUT of the same group could deduplicate against the failed PUT's staged chunks. When the sealed segment was lost, or a frame was half-written, that PUT was acknowledged while referencing chunks no durable segment holds. The failed PUT's staged locations also entered the in-memory catalog under the wrong slot, so later transactions of the same process deduplicated against them too. Reads of those objects failed (`content hash mismatch`). **The store then refused to open** (`references missing chunk`). | the transaction is poisoned; `Store::commit_group` drops it, answers the failed PUT `aborted` (503 + `Retry-After`, or 507 for ENOSPC; nothing published) and restages the other operations in a fresh transaction, at most 4 transactions per group |
| The group's own commit fails (final seal, manifest) | every PUT of the group gets the commit outcome | unchanged (P-1) |

Detection in existing stores:
- An affected store does not open; the error names the first affected object.
- From the closure on, `nmm verify` then runs `Store::scan_references` and lists **every**
  object version with missing chunks. The scan is read-only.
- In a live process, deep verify also checks each catalog location against the segment footers.
  On `87ecf72` a process holding the corrupted catalog verified clean
  (`bench-results/phase1-closure/d1/legacy-effects.txt`).
- No salvage tool exists. An affected store must be restored from a copy, or the listed versions
  must be removed by hand (open item).
