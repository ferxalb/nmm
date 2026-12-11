# NMM — Invariants

Phase 1.3 reference. Each invariant says what must hold, where it is enforced, and which tests
check it. "Tested" means the listed tests exercise the property. It does not mean that untested
failure modes are impossible. Each invariant's status records the evidence it rests on.

Notation: *store seq* is the manifest sequence. *Retained* means reachable from the newest
manifest, a snapshot, a pin, or a manifest that was current within the GC grace window.

## Storage (nmm-core)

| ID | Invariant | Enforced in | Tests |
|---|---|---|---|
| S-D1 | **No acknowledged write is lost.** `commit()` returns only after the manifest is durable, and every segment it references was durable before the manifest existed (fsync file, rename, fsync dir; manifest by tmp+fsync → `link` → fsync dir). | `Txn::commit`, `LocalBackend` | `power_loss.rs`, `bench/crash_test.py` (SIGKILL), `interrupted_compaction_and_gc_at_every_io_boundary` |
| S-D2 | **Atomic publication.** A commit becomes visible all at once through one manifest create-if-absent; a crash before it leaves only unreferenced segments. | `Txn::commit` | `power_loss.rs`, `model.rs` |
| S-D3 | **Writer fencing.** Two writers cannot both publish `manifest/<seq+1>`: the loser gets `Conflict`; a writer older than the GC boundary is fenced by `gc/boundary-<seq>`. | `create_if_absent`, GC boundary | `store.rs`, `s3_emulated.rs` |
| S-V1 | **Monotonic versions.** Within a key, versions strictly increase for the life of the store, including across `prune_deleted` compaction (the trailing tombstone carries the counter). | compaction (A1/A2 fix) | `versions_stay_monotonic_after_prune_deleted`, `model.rs` |
| S-V2 | **No resurrection.** A key whose newest version is a tombstone reads as deleted after any compaction/GC. | compaction | `prune_deleted_never_resurrects_a_deleted_key`, `model.rs` |
| S-R1 | **Reference stability.** `nmm://ns/key?v=N` denotes the same bytes for as long as version N is retained (follows from S-V1 and content addressing). | IDs are content-derived | `model.rs` (reads checked against the model after every step) |
| S-R2 | **No dangling chunk references.** A published manifest never references a chunk absent from every retained segment (commit re-validates dedup decisions under the snapshot that supplies its base). | `Txn::commit` (A3) | `commit_across_compaction_never_publishes_dangling_chunks` |
| S-G1 | **Safe reclamation.** GC deletes a segment only if no retained manifest references it, measured from supersession time, and re-checks age right before each delete. | `Store::gc` (A4) | `gc_grace_counts_from_supersession_not_segment_age`, `model.rs` |
| S-B1 | **Byte-exact verified reads.** With `verify_reads` (default) a read returns exactly the stored bytes or an error: each decoded chunk is re-hashed against its content id; `read_fragment` checks the delivered range against the fragment BLAKE3 and falls back to whole-chunk verification. | `read_*`, `read_fragment` | bit-flip test, LongMemEval citations (2,914/2,914) |

**Fragment integrity vs. frame verification.** `read_fragment` decodes a frame only up to the last
needed byte and checks the delivered *range* against the 128-bit fragment hash. The index recorded
that hash from chunk-verified bytes. This proves the delivered bytes equal the indexed bytes. It
does not verify the rest of the frame. A full-chunk verification (`read_range`, `read_to`)
re-hashes every touched chunk against its keyed content id. Both are verified reads. They differ
in what they cover: the cited range versus every byte of the touched chunks.

## Index (nmm-index)

| ID | Invariant | Enforced in | Tests |
|---|---|---|---|
| I-L1 | **Committed side log is authoritative.** Each partition's side log is appended and fsynced before Tantivy commits payload `{seq, log_len}`; on open the log is truncated to `log_len`. Everything else in the side table (checkpoints, in-memory state) is derived from that prefix. | `update_partition`, `NsPartition::open_or_create` | `search_versions_dedup_budget_exact_and_recovery` |
| I-L2 (Phase 1.3, E1) | **Failure atomicity of `update`.** If updating a partition fails, the in-memory instance (which may hold entries without durable log records or committed documents) is discarded from the cache and the live set; the next use reopens from the committed log. | `Index::update` → `discard_partition` | `failed_update_leaves_partition_consistent_with_its_log` |
| I-C1 | **One live instance per namespace** while it can be written (A5): opens of a namespace are single-flight (per-namespace gate, Phase 1.3); an evicted instance still held anywhere is revived, not reopened. The one exception is I-L2: a discarded instance may still serve in-flight reads, but it is never written again. | `get_or_open_ns` | `evicted_but_held_partition_is_reused_not_reopened`, `per_namespace_lru_cache_lazy_loading_and_concurrent_readers` |
| I-C2 | **Eviction never changes results.** Hit lists with any cache size equal those with no evictions. | (design) | `side_checkpoints_preserve_hits_across_reopen_eviction_and_corruption`, `bench/p12/cache_churn.py` (`differing_hit_lists`) |
| I-C3 | **Bounded open partitions.** At most `max_open` partitions are cached; evicted handles are dropped outside the cache lock. Memory of an evicted partition is released when its last in-flight user finishes. | `NsCache` | `cache_stats` accounting |
| I-IX1 (Phase 1.3) | **Checkpoint equivalence.** A side-table checkpoint `frags.ckpt` covering log length `L` loads to exactly the table a full replay of `log[..L]` produces: same key and fragment numbering, same per-fragment occurrence sequence (newest first). Loading = checkpoint + replay of `log[L..log_len]`. | `side.rs` | `checkpoint_generations_match_flat_reference` (40 seeds × 6 rounds, differential vs flat model) |
| I-IX2 (Phase 1.3) | **Checkpoints are immutable and published atomically.** Written to a unique temporary file, fsynced, renamed over `frags.ckpt`, directory fsynced; never modified in place. This is the safety condition for memory-mapping them. | `NsSide::write_checkpoint` | (by construction; see `NATIVE_KERNELS.md`/`ENGINEERING.md` on `unsafe`) |
| I-IX3 (Phase 1.3) | **Checkpoint binding and validation.** A checkpoint is used only if: magic/version match, the header BLAKE3 matches, the file length equals the length implied by its counts, key and occurrence offsets are monotonic and in range, keys are UTF-8, `L ≤ committed log_len`, and the BLAKE3 of the 64 KiB of log before `L` (plus `L`) equals the recorded value. Otherwise it is ignored and the full log is replayed. The **body** checksum is not checked on open (it would cost O(size) per open, the cost being removed); `Index::verify_checkpoints` checks it. A body corruption that passes the structural checks can therefore produce wrong *candidate locations*, never out-of-bounds access, and never unverified bytes. Delivered text is always checked by S-B1 against the fragment hash. | `side.rs` | `corrupt_or_unbound_checkpoint_is_rejected_and_log_replayed`, `side_checkpoints_preserve_hits_across_reopen_eviction_and_corruption` |
| I-IX4 (Phase 1.3) | **Bounded replay.** After every committed update, a checkpoint is written when the uncovered tail is ≥ `min_tail` (256 KiB) and either ≥ `max_tail` (4 MiB) or ≥ ¼ of the log. Opening an index without a usable checkpoint whose tail exceeds the policy writes one. Replay work per open is therefore ≤ max(4 MiB, ¼ · log) of log bytes, and in steady state ≤ 4 MiB. Checkpoint failures are not update failures. | `CheckpointPolicy` | `checkpoint_policy_bounds_tail` |
| I-G1 | **Coherent generations for a query.** A query reads one Tantivy searcher and the side table under one read lock per partition, for its whole duration. A concurrent update holds the write lock while it mutates the side table and reloads the reader after commit. A query therefore sees either the old or the new committed generation of each partition, never a partial one. (Cross-namespace queries take each partition's generation independently; they are not one atomic multi-partition snapshot.) | `search`, `search_multi` | concurrent reader test |
| I-R1 | **Deterministic ranking.** Same index generation and query → same hit list (ties: score, namespace, Tantivy order; primary occurrence = smallest `(key, offset)` among visible occurrences, which is independent of iteration order because `(key, offset)` is unique among visible occurrences). | `search*`, `resolve_*` | `bench/p12/compare_hits.py` gates |

## Lifecycle of a partition (Phase 1.3)

```
closed ──open (single-flight)──► cached ──LRU evict──► evicted-but-held ──last Arc dropped──► closed
             │                     ▲   │                    │
             │                     └───┴──── revive ◄──────┘
             └─ load: checkpoint (mmap) + log tail replay; checkpoint once if tail exceeds policy
update ok:   side += entries; log append+fsync; Tantivy commit; reader reload; maybe checkpoint+rebase
update err:  instance discarded (not cached, not revivable); reopen replays committed log (I-L2)
```
