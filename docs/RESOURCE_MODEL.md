# Resource Model (Phase 1.4, P0-B)

This document lists every resource class of an NMM process, says how each is bounded, and
separates enforced bounds from estimates and from classes that are not accounted at all.
Measurements are in `docs/PHASE1.4.md` and `bench-results/p1.4/`. The plan and its gates are in
`docs/PHASE1.4_PLAN.md`.

Evidence classes, as used in `FAILURE_MODEL.md`:

- **[enforced]**: code refuses work beyond the bound, and a test shows the refusal.
- **[structural]**: the bound follows from the structure. For example, every producer blocks
  on its reply.
- **[estimate]**: the charge is a prediction that can be wrong. The measured error is reported.
- **[unaccounted]**: the class is neither charged nor bounded by bytes.

## 1. Budget primitive

`nmm_index::budget::Budget`:

- It has a name and a byte limit.
- `try_reserve(n)` is **strict**. It returns `Exhausted{name, requested, used, limit}` and
  never over-commits, including under concurrency (Loom model
  `loom_budget_admission_never_overcommits`).
- A reservation is an RAII `Charge`. Dropping the charge releases its bytes.
- `Charge::try_resize` grows strictly and always shrinks.
- `stats()` reports `limit`, `used`, `peak`, `charges`, `granted` and `rejected`.
  `Index::cache_stats()` exposes these for both index budgets.

This is the RocksDB `strict_capacity_limit` choice. Admission fails instead of overshooting.
The caller decides whether to evict, retry or reject (see `RESEARCH.md`, R14-7).

## 2. Resource classes

| Class | Bound | Mechanism | Evidence |
|---|---|---|---|
| Cached partitions: side-table heap, mapped checkpoint bytes, fixed overhead | `cache_bytes` (default 1 GiB, `NMM_INDEX_CACHE_BYTES`) | `PartCache` charges an estimate before open, then resizes the charge to the actual size. To make room it evicts **unpinned** LRU entries only (Arc strong count 1). If only pinned entries remain, the open **waits** (backpressure) for in-flight requests to unpin entries. It retries with backoff (0.2 ms doubling to 5 ms) for up to `NMM_INDEX_ADMISSION_WAIT_MS` (default 100 ms). After that it returns `Error::Busy` (HTTP 503). An estimate larger than the whole budget is rejected at once. | [enforced] `cache_byte_budget_rejects_instead_of_exceeding_and_recovers`, `admission_waits_for_a_pin_to_be_released_then_rejects_after_the_deadline`, the cache unit test and the Loom models (which run with wait 0) |
| Pinned readers (a search holding `Arc<NsPartition>`) | inside `cache_bytes` | An evicted-but-held partition **keeps its charge** until the last `Arc` drops. A revived instance is the same object, so it is not charged twice. | [enforced] Loom `loom_evicted_but_held_is_revived_not_duplicated`, `loom_charges_conserve_budget` |
| Open partitions (file descriptors, Tantivy readers) | `max_open` (default 64, `NMM_INDEX_CACHE_NS`) | count-based LRU | [enforced] since Phase 1.3 |
| Index writer working memory: Tantivy arena, prepared batch, delta growth | `writer_bytes` (default threads × 16 MiB + 128 MiB + 256 MiB + 64 MiB) | `update_partition` reserves the arena plus 16 MiB before Tantivy allocates. It then reserves each batch's prepared bytes, and batches are split at 128 MiB. | [enforced] reservation; [estimate] Tantivy's real arena use |
| Side-log replay buffer | `REPLAY_CHUNK` = 4 MiB plus one `MAX_RECORD` carry (64 KiB) | `replay_stream` reads the uncovered tail in pieces. Before Phase 1.4 it read the whole tail into one buffer. | [structural] `side_log` fuzz target (streaming equals one-shot) |
| Checkpoint candidates tried at open | `MAX_CANDIDATES` = 3 | `side::load` | [structural] |
| Full replays after a corrupt generation | one per corrupt generation | The writer publishes a replacement after the replay. | [enforced] `corrupt_generation_costs_one_full_replay_then_is_replaced` |
| Concurrent opens of one namespace | 1 | single-flight gate | [enforced] Loom `loom_single_flight_opens_once` |
| HTTP intake queue | `--queue-depth` (256) requests | `sync_channel::try_send`. When the queue is full, intake answers 503 with `Retry-After: 1`. A request older than `--deadline-ms` (5000) when a worker picks it up also gets 503. | [enforced] `serve` metrics `rejected_overload` and `rejected_deadline` |
| HTTP request bodies | threads × `max_body` | Bodies are read by workers after dequeue. A queued request is an unread socket. | [structural] |
| Write channel to the single committer | ≤ HTTP worker threads (`--threads`) queued jobs, plus the batch being committed | *(closure, D3)* Each producer blocks on its own reply channel. After `--write-timeout-ms` the producer answers 500 `indeterminate` and leaves, but its job stays queued until the writer takes it. Before the closure, the structural argument stopped holding at that point: a stalled writer accumulated one job and body per retry. Now a counter admits a job only below the bound; beyond it the PUT gets 503 `rejected` + `Retry-After`. | [enforced] `write_path.rs::timed_out_writes_keep_their_queue_slot_and_further_writes_get_503`, metric `nmm_write_queue_depth`, `nmm_http_rejected_write_queue_total` |
| Decompression output | `MAX_FRAME` = 16 MiB per frame | `codec` refuses a larger frame before allocating | [enforced] since Phase 1.1, `codec` fuzz target |
| Range reads | one chunk per step | `read_range` streams. Its peak is bounded by the chunk max (`ChunkParams.max`). | [structural] `range` fuzz target |
| Tantivy segment mmaps and page cache | `max_open` × the partition's index size | Tantivy `MmapDirectory`. These are file-backed, clean pages the kernel can reclaim. | [unaccounted] by bytes; see R-B1 |
| Tantivy reader heap (term dictionaries, fast fields) | `max_open` | not charged | [unaccounted]; see R-B2 |
| Allocator retention (freed but not returned) | none | none | [unaccounted]; measured as the RSS-vs-charge gap |

## 3. Estimates

`open_estimate(ns)` is charged before a partition opens:

```
PARTITION_FIXED_BYTES (256 KiB)
  + checkpoint file size              (mapped)
  + tail_bytes * HEAP_PER_LOG_BYTE    (4; the replayed tail becomes heap entries)
  + min(tail_bytes, REPLAY_CHUNK)     (the replay buffer)
```

After the open completes, the charge is resized to the actual
`PARTITION_FIXED_BYTES + heap_bytes() + mapped_bytes()`. `heap_bytes()` is based on capacity,
not on length. Two cases follow:

- **Over-estimate**: the open was refused, or other partitions were evicted, without need.
  The cost is latency, never safety.
- **Under-estimate**: the resize can fail. The open succeeds, and the partition is served
  once and then discarded from the cache (`overflow_discards` in the stats). The budget is
  never exceeded by more than the one in-flight partition's difference, and that difference
  is released when the request finishes.

The measured estimate error is in `PHASE1.4.md` §B.

## 4. What the budget is not

- It is **not a process RSS limit**. The cache budget covers the bytes NMM decides to keep.
  The classes marked [unaccounted] add to RSS, and page cache is charged to the cgroup on Linux.
  For a hard bound, deploy under a cgroup `memory.max` or `memory.high` (`DEPLOYMENT.md`),
  sized from the measurements in `PHASE1.4.md`.
- Mapped checkpoint bytes are charged at their full file size even when they are not resident.
  This is conservative.
- Store-side (nmm-core) memory is bounded structurally:
  - commits are single-writer;
  - a chunk is at most `ChunkParams.max`;
  - a frame is at most `MAX_FRAME`.

  It is not charged against a budget.

## 5. Open risks

- **R-B1.** Tantivy mmaps are bounded only through `max_open`. A namespace with a very large
  index can bring a large number of resident file pages into the cgroup.
  Mitigation: the `max_open` limit, plus cgroup reclaim of clean pages.
- **R-B2.** Tantivy reader heap is uncharged. It is measured indirectly, as the RSS-vs-charge
  gap at a fixed `max_open`.
- **R-B3.** `HEAP_PER_LOG_BYTE = 4` was derived from Phase 1.3 profiles. If a fragment
  distribution has very short records, the ratio can be higher. In that case the
  under-estimate path above applies.
- **R-B4 (disk, measured in P1-C).** Disk is not budgeted. Every commit writes a full JSON
  manifest, about 0.75–1.5 MB on the 186k-object scale store, and `serve` never runs GC.
  - A 2 % PUT mix at about 1,250 req/s gave about 16,700 group commits in 18 minutes and about
    15 GB of superseded manifests. A second run filled the disk.
  - `nmm gc --keep-manifests N` reclaims it (18 GB → 5.7 GB in 79 s).
  - Until GC is automatic or manifests are incremental (ARCHITECTURE R1), schedule
    `nmm gc` under sustained writes (AUDIT O4, PHASE1.4 risk R-9).
- **R-B5 (connections).** Each open keep-alive connection holds one HTTP pool thread, and
  nothing caps the number of connections (tiny_http accepts without bound). The intake queue
  bounds queued *requests*, not connections (AUDIT F7, O5).

## 6. Phase 1.5: bounds of `nmm serve` (R-11, R-9)

Every resource a client or the write rate can grow has a bound. Work beyond it is refused with
an explicit answer, or counted where no answer is possible (P-3).

| Resource | Bound | Beyond the bound | Counter (`/metrics`) |
|---|---|---|---|
| Served connections (one thread + one descriptor each) | `--max-connections` (1,024) | canned 503 + `Retry-After: 1`, `Connection: close`, written by one rejection thread | `nmm_http_connections_{active,peak,accepted_total,rejected_total}` |
| Connections waiting for a rejection | 64 (queue) + 1 (in progress, ≤ 250 ms) | closed without an answer | `nmm_http_connections_shed_total` |
| Accept failures (`EMFILE`, `ENFILE`, `ENOBUFS`, `ENOMEM`) | back-off 5 ms doubling to 1 s | the listener keeps running | `nmm_http_accept_errors_total` |
| Time one socket read or write may block | `--io-timeout-ms` (30 s) | connection closed (idle keep-alive, slow body, client not reading) | — |
| Requests waiting for a worker | `--queue-depth` (256) | 503 at once | `nmm_http_rejected_overload_total` |
| Time waiting for a worker | `--deadline-ms` (5 s) | 503 without executing | `nmm_http_rejected_deadline_total` |
| Request body | `--max-body` (1 GiB) | 413 | — |
| PUT wait for its group commit | `--write-timeout-ms` (60 s) | 500 `indeterminate` (the commit may still land) | `nmm_http_write_timeouts_total` |
| Group-commit batch | 4,096 requests | next batch | — |
| Transactions per group commit *(closure)* | 4. Each retry excludes at least one operation that failed after staging began | the remaining operations get 503 `aborted` | `nmm_commits_total` counts transactions |
| Filesystem free space | `--min-free-bytes` (256 MiB) + the batch | 507 `rejected` | `nmm_http_rejected_storage_total`, `nmm_disk_free_bytes` |
| Store footprint | `--max-store-bytes` (0 = off), measured each maintenance run plus bytes committed since | 507 `rejected` | `nmm_store_total_bytes` |
| Merge work per step *(1.6)* | every group ≤ `min(segment target, --merge-max-input-bytes)` and every step ≤ `--merge-max-input-bytes` (64 MiB), no exception (S-M4); prepared on the maintenance thread | next step | `nmm_merge_*`, `nmm_merge_prepare_{seconds_sum,max_seconds}` |
| Writer pause per merge *(1.6)* | publication only: validation, one manifest create, in-memory install (no segment building, no catalog rebuild); measured max 3.7 ms (b1) | — | `nmm_writer_maint_{seconds_sum,max_seconds,runs_total}` |
| Commits between merge steps *(1.6)* | `--merge-every-commits` (32), polled every 100 ms; while debt remains and the last step made progress, the next step starts within 10 ms | — | `nmm_commits_since_merge`, `nmm_merge_debt_{groups,bytes}` |
| Merge output space *(1.6)* | the step's planned input bytes must be free beyond `--min-free-bytes` and other reservations; they are reserved (counted against the free-space admission check) until publication | step skipped and counted, retried next trigger | `nmm_merge_skipped_space_total`, `nmm_merge_reserved_bytes` |
| Index update frequency *(1.6)* | at most one `Index::update` per `NMM_INDEX_BATCH_MS` (1,000 ms, capped at 1,000) | next window; freshness ≤ window + one update | `nmm_lite_index_seq` vs `nmm_lite_store_seq` |
| Index writer arena per update *(1.6)* | 1 thread × 16 MiB for updates under 8 MiB of input, else `threads` × 16 MiB (reserved before allocation, as in 1.4) | update refused (`Limit`), retried | — |
| Catalog checkpoint cadence *(1.6)* | written once `--checkpoint-every` (256) manifest segments are not covered by the newest checkpoint; a reopen reads at most that many footers beyond it | — | `nmm_checkpoints_total` |
| GC deletions per run | `--gc-max-deletes` (1,000) | deferred; while anything is deferred the next run starts after 200 ms instead of the full interval, so reclamation keeps up with any commit rate it can delete faster than | `nmm_gc_deferred` |
| Writer lease (time from a transaction's first upload to its publication) | 600 s, or `--gc-grace-secs` / 3 when that is smaller; a grace below 3 s is refused | the transaction aborts (503 `aborted`) instead of publishing a reference GC may already have deleted | — |
| Obsolete bytes | GC reclaims superseded manifests beyond `--keep-manifests` (16), except merge and compaction predecessors superseded less than `--gc-grace-secs` (1,800 s) ago (readers may still be reading their segments), and segments unreferenced for longer than the grace period. So everything obsolete became obsolete within the last grace period plus about one maintenance interval, and obsolete bytes ≤ (grace + 2 × interval) × (bytes written per second, merge rewrites included) + `keep_manifests` × manifest size. Measured: R9-2 (`bench/p15/r9_bounded.py`) | — | `nmm_store_obsolete_bytes` |
| Live segment count (manifest size) | bounded by the tiered merge plan (S-M2) and `--merge-every-commits` | merged after the next `merge_every_commits` commits | `nmm_store_segments`, `nmm_store_manifest_bytes` |

Threads: 1 accept, 1 rejection, ≤ `--max-connections` connection threads, 1 intake,
`--threads` workers, 1 writer, 1 indexer, 1 maintenance, plus rayon's pool (number of CPUs).

Descriptors: ≈ `--max-connections` + 65 + store and index files. At startup `nmm serve` warns
when the soft `RLIMIT_NOFILE` is below `max_connections + 321` (Linux, `/proc/self/limits`); it
does not change the limit. Below that, `EMFILE` is absorbed by the accept back-off.
