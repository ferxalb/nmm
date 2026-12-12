# NMM — Concurrency, ownership and `unsafe` (Phase 1.4)

This document covers the concurrency model of one store and its derived index, inside one
process and across processes. It also lists every `unsafe` block in the workspace with its
preconditions, and the mechanism that enforces each one. Companion documents:
[INVARIANTS.md](INVARIANTS.md), [RESOURCE_MODEL.md](RESOURCE_MODEL.md) and
[FAILURE_MODEL.md](FAILURE_MODEL.md).

## 1. Processes and directories

| Directory | Writers | Readers | Enforcement |
|---|---|---|---|
| store root | one: `Store::open_local_writer` takes an OS lock on `LOCK` | any number (`Store::open_local`) | `File::try_lock`. The lock is advisory. A writer that bypasses it is fenced by `create_if_absent` on `manifest/<seq+1>` (S-D3) and by the GC boundary (`gc/boundary-<seq>`, SlateDB RFC 0026 pattern). |
| `index/` | one: the first `Index` to take `index/WRITER.lock` (Phase 1.4, F1) | any number. Every other `Index`, in this or another process, is **read-only** | `File::try_lock` on `WRITER.lock`, held for the life of the writable `Index`. |

A read-only `Index` serves the committed state of each partition: the Tantivy commit, and
the side log up to the committed `log_len` it records. It never modifies the directory. It does
not truncate, write checkpoints, delete files or update. `Index::update` returns
`Error::ReadOnly`. `nmm search` on a read-only index skips its refresh and reports
`stale: true`. `nmm index --rebuild` refuses to delete an index another process is writing.

**Phase 1.3 defect F1.** Before Phase 1.4, every `Index` behaved as a writer. A second
instance, for example `nmm search` while `nmm serve` was updating, opened a partition and
truncated its side log to the last committed length. That destroyed records the writer had
appended and fsynced but not yet committed. When the writer committed `log_len` = its end of
file, the partition became unopenable with "side log shorter than committed". The second
instance could also publish checkpoints into the writer's directory. Regression tests:
`tests/regressions_p14.rs`. All three fail on `4355268`, and the evidence is in
`bench-results/p1.4/baseline-regressions.txt`.

**HTTP threads (`nmm serve`).** The server runs these threads:
- the accept thread, inside tiny_http;
- tiny_http's pool, with one thread per open keep-alive connection that reads its requests;
- `nmm-intake`, which moves requests into the bounded queue or answers 503;
- `--threads` workers;
- the committer;
- `nmm-indexer`.

Upstream tiny_http 0.12.0 could leave a new connection unread while its pool counted woken
threads as free (Phase 1.4 H1). The vendored copy queues a connection only while waiting
threads outnumber queued connections (`third_party/README.md`, `tests/http_conn_burst.rs`).
Connections are not capped (RESOURCE_MODEL.md R-B5).

## 2. Lock inventory and order (nmm-index)

Locks are listed outermost first. A thread only ever acquires locks in this order. Not every
lock is taken on every path.

| # | Lock | Scope | Held across slow I/O? |
|---|---|---|---|
| L1 | `Index::update_lock` (Mutex) | the whole `update`; serializes updates | yes, by design: updates are serialized |
| L2 | per-namespace single-flight gate (`PartCache::opening[ns]`) | one partition open | yes: the open itself, but only that namespace waits |
| L3 | `PartCache::inner` (Mutex) | map lookups and inserts, LRU tick, victim selection | **never**. Victims are returned and dropped after unlock (C-4) |
| L4 | `NsPartition::side` (RwLock) | read: a whole search, including store reads; write: applying an update batch, swapping a base (rebase) | read: yes (store reads). write: only CPU work and the rebase `open` of a just-written file |
| L5 | `NsPartition::log` (Mutex) | side-log append + fsync; checkpoint log-tail hash | yes (fsync) |
| L6 | `NsPartition::payload`, `vis_epoch`, `charge` (Mutex) | single field updates | no |
| L7 | `Budget::st` (Mutex) | counter arithmetic | no |
| — | `Index::meta` (RwLock) | `indexed_seq`, `ns_stats`; written at the end of `update` together with `meta.json` | write: yes (fsync of `meta.json`), with L1 held |
| — | `Store::state` (RwLock, nmm-core) | taken by `store.head`/`locate` under L4-read; the commit's write lock takes no index lock | no (store reads resolve locations under the lock and do I/O after) |

Lock order: L1 → L2 → L3 → L7, and L1 → L4 → L5 → L6 → L7. L3 is never held while L4 or L5 is
acquired. `cache_stats` takes L3 and releases it, then takes L4-read per partition. A search
takes L4-read, then `Store::state` (read). A store commit takes `Store::state` (write) and no
index lock, so there is no cycle.

**Known contention, not a correctness issue.** A long search holds L4-read while it reads
from the store. An update of the same partition waits for L4-write. The other partitions are
unaffected.

## 3. The partition cache (`nmm-index/src/cache.rs`)

The cache is generic over the cached value (`PartCache<V>`), so the Loom models test the
production code. In `lib.rs` the value is `NsPartition`.

- **C-1, one live instance per namespace.** A miss takes the namespace's gate (L2). Under the
  gate it re-checks the cache and the `live` map, which holds a `Weak` to every instance alive
  in the process, cached or not. A live instance is revived, not reopened. Only then does
  `open` run.
- **C-2, bounded count.** `max_open`, from `NMM_INDEX_CACHE_NS`, bounds cached partitions and
  so the descriptors they hold.
- **C-3, byte admission.** Before `open` runs, an estimate is reserved from the cache budget.
  If that fails, unpinned least-recently-used entries are evicted one at a time; an entry
  counts as unpinned if `Arc::strong_count == 1`, read under L3. If none is left, the open
  waits for pins to be released. It holds only its key's gate (L2), never L3, and retries with
  backoff for up to the admission wait (`NMM_INDEX_ADMISSION_WAIT_MS`, default 100 ms). If the
  wait runs out, the open is refused with `Error::Busy`. An estimate above the whole limit is
  refused at once. After the open, the charge is corrected to the measured cost. The Loom models
  run with wait 0. The wait loop only repeats the modelled `reserve` step, and a sleep adds no
  new interleaving that matters for safety: a gate holder waiting blocks only other opens of the
  same key.
- **C-4, no slow work under L3.** See §2.
- **Generation ownership.** An `NsPartition` owns its side table, which owns its checkpoint
  base (`Mmap` or heap copy), and its `Charge`. Every search holds an `Arc<NsPartition>` for its
  whole duration. The mapping and the budget charge are therefore released exactly when the
  last search or update using that instance finishes, whether or not the cache still lists it.
- **Benign leak.** A gate is retired when only the map and the retiring thread hold it. Two
  threads that finish the same namespace's open at the same time may both see a third
  reference and both keep the gate. One empty `Mutex` per namespace can remain in `opening`.
  This is bounded by the number of namespaces.

**Loom models** (`cache.rs`, `mod loom_models`), run with
`RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3 cargo test -p nmm-index --lib --release loom_`:

| Model | Property |
|---|---|
| `loom_single_flight_opens_once` | 2 concurrent misses: exactly 1 open, both get the same instance, budget fully released after the last drop |
| `loom_evicted_but_held_is_revived_not_duplicated` | a holder, an evicting open of another key, and a reopen in a 1-entry cache: never two instances |
| `loom_budget_admission_never_overcommits` | two 60-byte opens and a pinned 60-byte instance being released, against a 100-byte budget: peak ≤ limit, all bytes released |
| `loom_charges_conserve_budget` | concurrent reserve, resize and drop: `used`/`charges` return to 0, peak ≤ limit |
| `loom_discard_races_with_get` | discard (I-L2) racing a hit and a miss: no panic, no leaked charge |

The models were validated by mutation: each mutation was applied to a copy of the source, run,
and reverted. Removing the gate made `loom_single_flight_opens_once` fail. Admitting up to 2×
the limit made both budget models fail. Removing revive made
`loom_evicted_but_held_is_revived_not_duplicated` fail. Evidence:
`bench-results/p1.4/correctness/loom.txt`.

**Limits of the Loom evidence.** `Arc`/`Weak` are `std` in the model, because Loom has no
`Weak`, so their reference-count atomics are not permuted. The models rely on reading
`strong_count` under L3, and on every clone of a cached `Arc` happening under L3 or from an
`Arc` the cloner already owns. Opens in the models are closures, not file I/O. Relaxed
atomics outside the cache, such as `vis` slots and metrics, are not modelled.

## 4. Checkpoint generations and mappings

| Event | Who | Protocol |
|---|---|---|
| publish | writer only | write `frags.ckpt.<pid>.<n>.tmp` (`create_new`), fsync, chmod read-only, rename to a fresh `frags.<log_len:016x>.<nonce:016x>.ckpt`, fsync dir. The target name is never an existing file (I-IX2). |
| select | anyone | newest generation by name with `log_len ≤ committed`, then legacy `frags.ckpt`; at most 3 candidates validated (I-IX5) |
| rebase | writer, under L4-write | open **the exact path just written** (no name race), check counts, swap base |
| delete | writer only | `gc_generations(dir, keep)`: every other generation, the legacy file unless it is `keep`, and `*.tmp`; after rebase and on writer open |
| unmap | last owner of the side table | `Drop` of `Mmap` |

Platform semantics, from memmap2's contract and OS behaviour:
- **Unix (Linux and macOS).** Unlinking or renaming a mapped file does not invalidate the
  mapping. The inode lives until the last mapping and descriptor go. Readers in other
  processes keep their generation after the writer deletes it.
- **Windows.** Renaming over, or deleting, a file that has a mapped view fails
  (`ERROR_USER_MAPPED_FILE` / access denied) [mem]. It was not executed here, because no
  Windows host is available. Phase 1.3 renamed every new checkpoint over the mapped
  `frags.ckpt`, so on Windows every checkpoint after the first would have failed and replay
  would have grown without bound. Phase 1.4 never renames over a file. A deletion that fails
  is counted (`GcInfo::failed`) and retried at the next GC. Published files are read-only, so
  deletion clears the attribute first (`remove_file_any`).

## 5. `unsafe` inventory (gate A1)

| ID | Location | Operation | Preconditions | Enforced by |
|---|---|---|---|---|
| U1 | `nmm-index/src/side.rs` `Base::open` | `Mmap::map(&file)` of a checkpoint generation | memmap2: UB if the file is modified, in or out of process, while mapped | (1) NMM never writes, truncates or extends a published generation. The only writes go to a `create_new` temporary, which is then renamed to an unused name. (2) Only the `WRITER.lock` holder deletes generations, and on Unix unlink does not affect mappings. (3) Published files are read-only (mode bits). (4) Every access is a bounds-checked slice of the length validated at open. **Not enforced:** another program, or root, truncating or rewriting the file in place. That can raise SIGBUS or present changed bytes. The mitigation is `NMM_INDEX_NO_MMAP=1` (heap copy), and Miri builds use the heap path. |
| U2 | `nmm-cli/src/serve.rs` `bind_nodelay` | `libc::setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &c_int, size)` | valid open socket fd; option pointer valid for `size` bytes | `fd` borrowed from a live `TcpListener` in scope; `one` is a local `c_int`; `size_of::<c_int>()` |
| U3 | `nmm-cli/src/main.rs` `main` | `libc::signal(SIGPIPE, SIG_DFL)` | called before other threads exist; valid signal | first statement of `main`, single-threaded |
| U4 | `nmm-cli/src/bench.rs` | `libc::posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED)` | valid fd | `fd` of a `File` open in scope; benchmark-only path |
| U5 | `nmm-core/src/fault.rs` `fire` (Phase 1.4) | `libc::kill(getpid(), SIGKILL)` | none (no memory involved) | only reached when a fault rule configured by `NMM_FAULT` fires |

No other `unsafe` exists in the workspace (`grep -rn unsafe crates/`). Foreign code comes in
through dependencies: zstd (C), BLAKE3 (SIMD/asm with runtime dispatch), SQLite (bundled C,
benchmarks only) and Tantivy. Tantivy maps its own segment files with the same memmap2
contract. Its files are immutable once written, and Tantivy's own GC deletes them only when
unused.

## 6. Phase 1.5 additions

- **U6** (`nmm-cli/src/serve.rs`, `free_bytes`): `libc::statvfs` for the storage reserve. Argued
  in `ENGINEERING.md` §6.6.
- Threads of `nmm serve` and their roles: `ENGINEERING.md` §6.3 and `RESOURCE_MODEL.md` §6.
- `Store::refresh` is safe from any thread (S-C1); the regression test is
  `concurrent_refresh_never_rewinds_or_corrupts_the_writer_state`.

## 6a. Phase 1.6 additions

- **Merge preparation off the writer.** `Store::plan_merge` takes the state read lock once to
  clone the manifest. `prepare_merge` takes no store lock: it reads immutable segment files and
  uploads new, unreferenced ones. `publish_merge` runs on the writer thread (serialized with
  commits by the single writer loop), and `install_merge` takes the state write lock once. If the
  state moved since publication began (only a concurrent `refresh` can do that), it falls back
  to `refresh()` (S-C1 holds).
- **Order of reservations in `serve`.** The maintenance thread takes the merge disk reservation
  (`Budget::reserved`, an atomic) before preparing and releases it after the writer replies. No
  lock is held across the channel round trip. The writer never waits for the maintenance thread.
- **Determinism tests** set `Index::threads` directly to build the same documents with 1, 3 and
  4 indexing threads (`nmm-index/tests/determinism.rs`).

## 7. Analysis-tool divergences and third-party findings (rule P-6)

### 7.1 Code that differs under Miri

| ID | Where | Under Miri | Native | Why it is acceptable |
|---|---|---|---|---|
| D1 | `nmm-index/src/side.rs` `Base::open` | heap copy of the checkpoint | `mmap` unless `NMM_INDEX_NO_MMAP=1` | Miri cannot run `mmap` (FFI). The heap path is a supported production mode, so Miri checks a path production can take; the mmap path is covered by U1's argument, not by Miri. |
| D2 | `nmm-index/src/side.rs` `sync_dir` | skips the directory fsync | fsyncs | Miri does not support directory fsync. Durability is not something Miri checks. |
| D3 | `side.rs` tests | 3 seeds, corruption stride 61 | 40 seeds, stride 7 | test sizes only |
| — | `side.rs` `verify_body` | **removed in Phase 1.5** | | Phase 1.4 hashed with `update` under `cfg(miri)` and `update_rayon` natively. Production now hashes on one thread too (it only serves `verify_checkpoints`), so there is no divergence. |

### 7.2 Third-party reports (R-12)

Reproducers, outputs and the script are in `bench/p15/r12/` and `bench-results/p1.5/r12/`.

**crossbeam-epoch 0.9.21, Miri Stacked Borrows, `Local::element_of`.** Reproduced in 25 lines
without rayon or NMM: two threads register with one `Collector` and pin; `Global::try_advance`
iterates the participant list and casts `&Entry` (the first field of a `#[repr(C)] Local`) to
`&Local`. Stacked Borrows rejects this container_of cast because a reference only grants access
to its pointee; Tree Borrows accepts it.
- Stacked Borrows: UB report, same frame as Phase 1.4 (`epoch-sb.txt`).
- Tree Borrows, 16 seeds with the data-race detector: pass (`epoch-tb.txt`).
- Upstream `main` (`02fb08a6` "epoch: Fix stacked borrows violations", Feb 2026, raw pointers
  instead of references): pass under Stacked Borrows (`epoch-sb-main.txt`).
- Upstream `v0.8-next` (0.9.22 in preparation, 2026-12-10): still fails under Stacked Borrows
  (`epoch-sb-v0.8-next.txt`); the fix is not backported to the 0.9 line.
- *Classification:* an aliasing-model violation in third-party code, fixed upstream on `main`,
  not UB under Tree Borrows. Not a false positive and not an NMM defect. NMM reaches it through
  rayon (store footer reads, index updates, tantivy).
- *Separate upstream defects* found while triaging: 0.9.22 will carry two memory-ordering fixes,
  #1355 (`Local::pin` ordering on non-x86) and #1363 (acquire-only CAS when unlinking a deleted
  participant; reported by TSan). Both are unreleased today. x86-64 (the tested platform) is
  outside #1355; #1363's window needs a participant thread to exit. Rayon's global pool threads do
  not exit, but Tantivy's per-writer pools do. **Action:** update to crossbeam-epoch 0.9.22 as
  soon as it is published (`cargo update -p crossbeam-epoch`) and re-run `bench/p15/r12/run.sh`.
  Until then, risk R-15 is open.

**oneshot 0.1.13, TSan, 8 reports in Phase 1.4.** Reproduced in 40 lines without Tantivy: the
receiver takes a message already sent by a thread that is never joined (Tantivy's
`FutureResult::wait` with a rayon worker as sender). TSan reports the same lines (668, 1327, 1472)
7 times (`oneshot-tsan-0.1.13.txt.gz`). A first version that joined the sender before `recv` reported
nothing, because the join itself orders the accesses.
- *Protocol:* the sender writes the message and then `fetch_add(1, AcqRel)` on the state. The
  receiver does `load(Relaxed)` and sees `MESSAGE`, then `fence(Acquire)`, then reads the message.
  A release operation synchronizes with an acquire fence that follows a load reading its value
  (C++20 [atomics.fences]/4, adopted by Rust), so the read happens after the write.
- TSan does not support standalone fences (Rust unstable book, sanitizer chapter; RESEARCH R14-8).
- With the two fences of the reported branch replaced by `load(Acquire)` of the same state (no
  store intervenes, so the substitute is equivalent): **0 reports** (`oneshot-tsan-acqload.txt`,
  patch `bench/p15/r12/oneshot/oneshot-acqload.patch`).
- Miri, which models fences and weak memory, with its data-race detector: no race on 32 seeds
  (`oneshot-miri-0.1.13.txt`).
- *Classification:* **false positive of TSan's fence modelling**, supported by the reproducer,
  the substitution experiment and an independent checker. It is not suppressed in NMM's TSan
  configuration; a future TSan gate should use the suppression
  `race:oneshot::Receiver*recv` with a link to this section, or a Tantivy/oneshot version whose
  sync path no longer relies on standalone fences.
