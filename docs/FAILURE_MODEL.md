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
  - `eio`: EIO.
- `fault::scoped(rules, || …)`, thread-scoped, for in-process tests.

| Point | Where | State at that instant |
|---|---|---|
| `store.commit.before_manifest` | `Txn::commit`, after segments are durable | segments durable, unreferenced |
| `backend.create_if_absent.before_sync` | local manifest/pin/checkpoint create: temporary written, not fsynced | nothing published |
| `backend.create_if_absent.before_link` | temporary durable, not linked | nothing published |
| `backend.create_if_absent.after_link` | **manifest published**; directory not yet fsynced | published, durable on journaling FS after the dir fsync; *ambiguous to the caller* |
| `store.commit.after_manifest` | published and durable; GC-boundary check and in-memory apply pending | published; caller sees an error ⇒ *ambiguous* |
| `backend.put_file.before_rename` / `after_rename` | segment upload (local rename) | segment not yet visible / visible but unreferenced |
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
| I/O error (EIO/ENOSPC) at any store commit boundary | `commit` returns an error. After reopen, the store shows the transaction completely or not at all. An error after publication (`after_link`, `after_manifest`) is an **ambiguous response**: the write may be durable although unacknowledged. A client reconciles by reading back, which never yields a partial state. | [local] `tests/model.rs` (fault-injected commits, ≥ 10,000 seeds) |
| The same `Store` instance after an ambiguous commit error | Not self-healing. Its in-memory state lacks the published commit, so its next commit conflicts on `manifest/<seq+1>` (`Error::Conflict`, nothing published) until the store is reopened. **Liveness limitation, not a safety defect**: risk register R-5. | [local] by construction; the model always reopens after a failed commit |
| Crash or I/O error at any index update boundary | The update fails or the process dies. The committed side-log prefix and Tantivy state stay consistent: the uncommitted log tail is truncated by the next *writer* open. A retry converges to the same hits as a fresh rebuild, without duplicate occurrences (E1, E2). | [local] `lifecycle.rs::index_update_faults_at_every_boundary_converge_on_retry`, `model_index.rs`; [proc] §3 |
| I/O error or crash during checkpoint creation | It never fails an update and never changes results. The authoritative log is untouched, because checkpoint code only reads it. Leftover temporaries are removed by the next writer open. A generation published without the writer knowing is valid and is used on the next open. | [local] `lifecycle.rs::checkpoint_publication_faults_never_harm_the_log_or_results`, `regressions_p14.rs::writer_removes_temporary_checkpoint_leftovers_after_a_crash` |
| Corrupt, stale, foreign or incompatible checkpoint | It is rejected by header checksum, structure checks, name/header `log_len` identity, or the log-tail binding, and the log is replayed. In a writer, the rejected file is deleted and replaced, so it costs **one** full replay. At most 3 candidates are validated per open. Body corruption that passes the structural checks can yield wrong *candidates*, never out-of-bounds access and never unverified bytes. Delivered text is checked against the fragment hash (S-B1). `Index::verify_checkpoints` checks bodies. | [local] `side.rs` tests, `lifecycle.rs::corrupt_generation_costs_one_full_replay_then_is_replaced`, fuzz target `checkpoint` |
| Corrupt side log (bit flip inside the committed prefix) | The open fails with `Error::Corrupt` for that namespace. Other namespaces are unaffected. The index is derived: `nmm index --rebuild`. Replay memory stays bounded on corrupt input (4 MiB pieces, records ≤ 64 KiB). | fuzz target `side_log` |
| External mutation of a mapped checkpoint (truncate or rewrite in place) | **Not protected** (U1): it can raise SIGBUS or yield changed bytes, but never unverified *delivered* text. Mitigation: `NMM_INDEX_NO_MMAP=1`. | qualified, not tested |
| Two processes on one index | One writer (`WRITER.lock`). Every other instance is read-only and never modifies the directory (F1). | `regressions_p14.rs` (fail on `4355268`), `lifecycle.rs::concurrent_publication_eviction_and_foreign_readers_are_safe` |
| Resource exhaustion (cache budget) | An open that cannot fit after evicting unpinned partitions waits up to 100 ms for pinned partitions to be released, and is then refused (`Error::Busy`, HTTP 503 + `Retry-After`). Nothing is admitted over budget. | `lifecycle.rs::cache_byte_budget_rejects_instead_of_exceeding_and_recovers`, Loom models, B3 sweep |
| HTTP overload | Admission is bounded: queue of `--queue-depth`, then an immediate 503. A request that waited longer than `--deadline-ms` gets 503 without being executed. The server recovers when load falls. | P1-C open-loop results ([BENCHMARKS.md](BENCHMARKS.md) §Phase 1.4) |
| Stale writer / expired lease (remote) | A writer behind the GC boundary is not acknowledged (S-D3). Lease expiry aborts the commit before publication. | [emu] `s3_emulated.rs`, `store.rs` tests |
| Lost response / ambiguous remote create | Reconciled through `x-amz-meta-write-id` (R2's documented guidance). | [emu] `s3_emulated.rs` (Phase 1.2 fix) |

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
