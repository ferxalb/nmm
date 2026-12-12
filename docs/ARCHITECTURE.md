# NMM — Architecture (Phase 0)

NMM is a modular monolith: one native Rust executable (`nmm`) built from three crates.

```
crates/
  nmm-core   storage engine: chunking, hashing, codecs, segments, manifests, backends, store
  nmm-index  retrieval: fragments, Tantivy postings, side log, budget-aware search
  nmm-cli    the `nmm` binary: CLI, HTTP server, benchmark harness
```

Runtime dependencies are libraries linked into the binary (zstd and SQLite compile from source,
the rest is pure Rust). No database server, no JVM, no Python, no model inference on any path.

## 1. Data model

| concept | meaning |
|---|---|
| **store** | one directory (local backend) or bucket prefix (object backend) = one tenant |
| **tenant key** | random 32 bytes generated at `nmm init`; every content ID is keyed with it |
| **namespace** | `[A-Za-z0-9._-]{1,128}`, groups keys (per agent, per repo, per memory type…) |
| **object version** | immutable `(ns, key, version)` → ordered chunk list, size, root hash, metadata |
| **chunk** | content-defined piece of an object (FastCDC 2020, default min/avg/max 16/64/256 KiB) |
| **segment** | immutable file holding compressed chunk frames + footer index + commit records |
| **manifest** | `manifest/<seq>.json`, the full list of live segments; the commit point |
| **snapshot** | a record naming a manifest sequence: O(1), no data copied |
| **fragment** | retrieval unit (≈0.4–2 KiB, line-aligned, content-defined) used by the index |

Identifiers:
- `chunk_id = BLAKE3_keyed(K_chunk, bytes)` with `K_chunk = BLAKE3_keyed(tenant_key, "nmm/v1/chunk-id")`.
- `object_root = BLAKE3_keyed(K_object, [(chunk_id, len)]…, size, n)`. It commits to every byte
  (each chunk id does) without a second pass over the content.
- `segment_id = hex(BLAKE3(footer)[..16])`. Segment names are content-addressed, so storing one
  again is idempotent.

Tenant-keyed IDs mean the same bytes in two tenants produce unrelated IDs. Cross-tenant dedup,
and the "does tenant X hold file F" side channel it opens, are impossible by construction.
Dedup is global *within* a tenant, across all namespaces and versions.

## 2. On-disk formats

### Segment (`seg/<id>.nseg`)
```
"NMMSEG\0\x01"
frames…                    independently compressed chunks (zstd or raw), back to back
entries[n] × 48 B          chunk_id[32] | frame_off u64 | clen u32 | ulen:24 | codec:8
records (zstd)             catalog records of the commit (only in a commit's last segment)
trailer 80 B               entries_off | n | records_off | records_clen | records_ulen | blake3[32] | "NMMSEGFT"
```
- Opening a segment takes one read of the trailer and one read of the footer.
- Reading a chunk is one positioned read of `clen` bytes. Adjacent frames coalesce into one read.
- Frame integrity comes from content addressing: decoded bytes are re-hashed and compared with
  `chunk_id`. A separate CRC would be redundant.
- Every length and offset is validated before allocation. Decoded sizes are capped
  (`MAX_FRAME` = 16 MiB), and zstd decodes into a buffer of exactly `ulen` bytes, which
  neutralises decompression bombs.

### Records (inside a segment)
`Put{ns,key,version,ts_ms,size,root,chunks[(id,len)],meta}`, `Delete{ns,key,version,ts_ms}`,
`Snapshot{name,seq,ts_ms}`, in a bounds-checked varint binary encoding. The decoder rejects
counts that exceed the remaining input, size mismatches, and trailing bytes.

### Manifest (`manifest/<seq:020>.json`)
One JSON line (format, seq, writer, segment list), then one line holding its BLAKE3. A torn or
corrupt manifest fails the checksum. A reader then falls back to the newest valid one and
reports a warning.

## 3. Write path and acknowledgment semantics

```
put(stream) ─► StreamChunker (16 MiB window, bounded memory)
             ─► parallel keyed BLAKE3 per chunk
             ─► dedup against committed chunks ∪ chunks staged in this txn
             ─► parallel adaptive compression of new chunks (entropy probe → zstd → keep if ≥3% saved)
             ─► append frames to staged segment; seal + fsync + put_file when it reaches 64 MiB
commit()     ─► seal last segment with records → put_file
             ─► create_if_absent(manifest/<seq+1>)      ◄── COMMIT POINT
             ─► apply to in-memory state; return        ◄── ACK
```

**Invariant D1 (no acknowledged write is lost).** `commit()` returns only after the manifest is
durable, and every segment the manifest references was durable before the manifest was
created. Locally that means fsync(file), rename, fsync(dir) for segments, and
write+fsync tmp → `link()` → fsync(dir) for manifests.

**Invariant D2 (atomic commits).** A commit becomes visible all at once, through a single manifest.
A crash before the manifest exists leaves only unreferenced ("orphan") segments. They are invisible
to readers, listed by `verify`, and safe to delete.

**Invariant D3 (single writer).** Two layers enforce this. The local OS file lock is advisory.
The exclusive manifest create is the hard guarantee: a writer that bypasses the lock loses the
race on `manifest/<seq+1>` and gets `Conflict`. It does not overwrite. This also works unchanged
on object storage with conditional PUT (`If-None-Match: *`).

**Idempotency.** Re-putting byte-identical content with identical metadata returns the existing
version (`unchanged: true`) without writing anything, so client retries are safe. Segment
uploads are idempotent because they are content-addressed.

**Group commit (server).** Concurrent PUTs queue to one writer thread, which drains the queue
into one transaction. Measured: 201 concurrent PUTs produced 43 manifest publications.

## 4. Read path

- `head(ns,key,selector)` takes a lock-free read of an in-memory catalog (BTreeMap per namespace).
  Selectors are `Latest | Version(v) | AsOfSeq(s) | AsOfTime(t)`, and snapshots resolve to `AsOfSeq`.
- `read_range(off,len)` binary-searches the chunk prefix sums and touches only overlapping chunks.
- `read_to(writer)` streams in 32 MiB batches. Within a batch, chunk locations are resolved under
  a short read lock, physically adjacent frames coalesce into ≤8 MiB reads, and frames decode
  in parallel (rayon). No lock is held during I/O.
- `verify_reads` (default on) re-hashes every decoded chunk, so a read never returns wrong bytes:
  it returns the right bytes or an error. The bit-flip test enforces this.

## 5. Retrieval (nmm-index)

- **Fragments** are content-defined at line granularity. A cut follows a line whose
  (whitespace-trimmed) hash ≡ 0 mod 8, once ≥384 B have accumulated. There is a hard cap of
  2 KiB, and over-long lines split at whitespace. An insertion changes ≤3 fragments (tested),
  so unchanged fragments keep their hash across versions.
- **Fragment dedup.** One Tantivy document per *unique fragment per namespace*. Each fragment
  carries a list of occurrences `(key, version, offset, len, line)`. Indexing a new version of a
  file adds postings only for the fragments that changed.
- **No stored text in the index.** Tantivy holds postings plus a `fno` fast field. Hit text is
  read from the compressed CAS through `read_range`, so the index does not duplicate content.
- **Crash consistency.** The side log is appended and fsynced, then Tantivy commits with
  payload `{seq, log_len}`. On open the side log is truncated to `log_len`. The index is derived
  state: `nmm index --rebuild` reconstructs it from the store.
- **Freshness.** Every response carries `index_seq`, `store_seq` and `stale`. The CLI catches up
  before searching unless `--no-refresh` is given. The server indexes in the background.
- **Query pipeline.** BM25 top-N (N = 4k, grown ×4 up to 65,536 while filters reject candidates)
  → fragment → visible occurrences (selector, key prefix, since/until) → deterministic primary
  occurrence (smallest key, offset; duplicates counted as `also_in`) → budget packing → optional
  text fetch. `exact` mode requires the literal to occur in the delivered fragment.
- **References.** Each hit carries `nmm://ns/key?v=N#bytes=a-b&root=…`, plus the full object root,
  the fragment hash and the first line number. An agent (or a verifier) can re-fetch exactly
  those bytes and check them against the root.

## 6. Backends

`Backend` exposes `put_file`, `create_if_absent`, `read_at`, `get`, `size`, `list` and `delete`.
That surface maps 1:1 onto S3/R2 (PutObject, PutObject `If-None-Match: *`, ranged GET, GET,
HEAD, ListObjectsV2). Phase 0 implements `LocalBackend` and the test-only `FaultBackend` (sliding
I/O failure, simulated ENOSPC). The S3/R2 backend is designed but **not implemented** (see risks).

## 7. Security and resource limits

| threat | mitigation |
|---|---|
| cross-tenant leakage / dedup side channel | tenant-keyed IDs; dedup domain = tenant |
| path traversal | key validation (no `..`, `.`, empty segments, leading `/`, `\`, control chars); backend key validation; `put` never follows symlinks |
| decompression bombs | `ulen` from footer capped at 16 MiB; zstd decodes into an exact-size buffer; records block capped at 1 GiB |
| hostile lengths in files | every count/length is checked against remaining input before allocation (property-tested) |
| unbounded memory on ingest | 16 MiB chunker window + one batch of compressed output; server bodies capped by `--max-body` |
| unsafe GC | no GC is implemented in Phase 0; orphans are only reported. A future GC must only remove segments unreferenced by every retained manifest *and* older than the writer lease |
| config secrecy | `NMM-CONFIG.json` (contains tenant key) is created with mode 0600 |

## 8. Trade-offs taken (and rejected alternatives)

| decision | alternative rejected | why |
|---|---|---|
| immutable segments + CAS manifest | SQLite as catalog | object-storage-native; same commit protocol locally and on R2; SQLite would need log shipping for remote durability |
| per-chunk independent frames | whole-object or multi-chunk frames | chunk-granular random access and selective transfer. Ratio cost measured in E2 |
| zstd level 3 | LZ4 (Xet) | text-heavy agent data: ratio matters more than the last 2x of decode speed. Ablation in E2 |
| FastCDC crate (v2020) | custom Gear chunker | established, tested, fast enough (E0) |
| Tantivy postings | custom inverted index / SQLite FTS5 | mature BM25 engine; FTS5 compared as a baseline (E4) |
| keyed BLAKE3 | SHA-256 | far faster per byte (E0); keyed mode gives tenant isolation |
| JSON manifest with full segment list | log-structured manifest | simple and debuggable. O(segments) per commit is a known scalability limit (R1) |
| in-memory chunk map and catalog | on-disk hash index | ~100–150 B/chunk in RAM; fine to ~10⁷ chunks. Revisit in Phase 1 (R2) |

## 9. Known limits and risks

- **R1 Manifest growth.** Each commit rewrites the full segment list. Fine for ≤10⁴ segments;
  needs checkpoints or incremental manifests and segment compaction.
- **R2 Open cost.** Opening reads every segment footer (in parallel). The catalog and chunk map
  live in RAM. Needs a persisted checkpoint to open in O(1).
- **R3 Object storage untested.** The conditional-PUT semantics of R2/S3 have not been verified
  against the real services in this phase.
- **R4 Power-loss model.** Tests cover process crashes (SIGKILL), I/O errors, ENOSPC and
  torn/corrupt files. Losing unsynced writes below the filesystem (an ALICE/LazyFS-style
  simulator) is untested.
- **R5 No GC/compaction.** Deleted data and small segments are retained forever in Phase 0.
- **R6 Index memory.** The side tables cost ≈60–100 B per fragment in RAM.


## 10. Phase 1 additions (see PHASE1.md for evidence)
- **Grouped frames** (`features: ["group-frames"]`): `Codec::ZstdGroup`; members of one zstd frame are consecutive segment entries sharing `(off, clen)`; the
  member's inner offset and the frame's decoded length are derived at footer-parse time (segment byte layout unchanged). Reads decode the frame once per run.
- **Namespace policies** in `NMM-CONFIG.json` (`policies`, `features`); unknown features refuse to open; Phase-0 configs open unchanged.
- **Batch ingest**: `Txn::put_batch/put_files` (cross-object parallelism, deterministic output).
- **Catalog checkpoint** `ckpt/<seq>.nck` (derived, optional) and **GC** with writer lease, grace period and a durable boundary `gc/boundary-<seq>`
  that fences stale writers (SlateDB RFC 0026 hazard). Invariant: a segment is deleted only if absent from the newest manifest, older than `grace`, and
  `grace > lease + clock skew`.
- **S3 backend** (`s3.rs`): see D1–D3 semantics; acknowledgement means manifest and segments are readable remotely.
- Risks R1/R2 (manifest growth, full in-RAM catalog) remain; R3 (real object storage) is implemented but unvalidated; R4 (power loss) and R5 (compaction) remain open.

## 11. Phase 1.1 additions (see PHASE1.1.md and RESEARCH.md)
- **Per-namespace index partitioning (format v2, `nmm-index`):** `index/meta.json` tracks global `seq` and namespace partition inventory; each namespace lives in `index/ns/<ns>/{tantivy,frags.log}`. Queries execute pure Block-Max WAND with no cross-namespace `ns` filter clause (**1.84×–2.92× faster warm p95** on 1.83M real occurrences). Open partitions are managed by a bounded LRU cache (`NMM_INDEX_CACHE_NS`, default `64`) with lazy loading on first access.
- **Retention-aware compaction & snapshot pins (`nmm-core`, `nmm compact`):**
  - Backward-compatible `orig_seq: Option<u64>` (`TAG_PUT_SEQ = 4`, `TAG_DEL_SEQ = 5`) preserves exact `Selector::AsOfSeq` visibility when retained versions are rewritten into a newer compacted segment.
  - Reader/snapshot pins (`pin/<id>.json`, optional TTL) via `pin_snapshot`/`unpin`/`active_pins` are honored by both `Store::gc()` and `Store::compact()`.
  - `Store::compact()` copies fully-live `Raw`/`Zstd`/`ZstdGroup` frames verbatim (zero re-compression) and repacks only partially-live group frames; `Store::refresh()` atomically reloads state across non-append compacted manifests.
- **S3/R2 spec hardening (`s3.rs`):** Adds `x-amz-meta-write-id` on conditional `PUT`s, distinguishes R2 `409 ObjectLockedByBucketPolicy` (retryable) from AWS S3 `409 ConditionalRequestConflict` (precondition failure), streams multipart uploads from disk in `part_size` buffers, and reconciles `404 NoSuchUpload` on ambiguous `CompleteMultipartUpload`. Real-service R2/S3 testing remains **UNVERIFIED** pending dedicated credentials/bucket.
- **Simulated power-loss testing (`PowerLossBackend`, `tests/power_loss.rs`):** Records every write/sync/link/delete barrier and replays crash images with unsynced drops, torn writes, and reordered manifests (distinguishing SIGKILL, simulated power loss, physical power loss, and remote durability).


## 12. Phase 1.2 changes (see PHASE1.2.md, AUDIT.md)

No on-disk format change. Stores written by Phase 1.1 open unchanged; stores written by
Phase 1.2 are readable by Phase 1.1 binaries (same segment, manifest, index layout).

**Write path.** `Txn::commit` validates, under the same state snapshot that supplies its base
manifest, that every chunk referenced by its Put records is committed or staged in this
transaction; otherwise it fails with `Conflict` before publishing (A3). Callers retry.

**Compaction.** A key whose newest version is a tombstone keeps that tombstone forever;
`prune_deleted` drops the unprotected versions *before* it (A1, A2: no resurrection, version
numbers stay monotonic, so a published `nmm://ns/key?v=N` always denotes the same bytes).
When compaction must re-encode live members of a partially-live group frame, it uses the highest
zstd level among the namespace policies of the retained objects that reference each chunk
(chunk ids are tenant-keyed, not namespace-scoped) instead of the store default (B-C1).

**GC.** Segments are live if referenced by the newest manifest, by any pinned/snapshot
manifest, or by any manifest that was current within the grace window (age counted from the
moment it was superseded, i.e. the successor's timestamp, not from segment mtime) (A4). Only
manifests contributing segments not otherwise live are retained for this purpose, so the
stale-writer fence (`gc/boundary`) still advances. Candidate age is re-checked right before
each delete.

**Read path.** `Store::read_fragment(o, off, len, expected_blake3_128)` decodes each overlapping
frame only up to the last needed byte (`codec::decompress_prefix`; in a grouped frame up to
`inner + end`), then verifies the delivered bytes against the fragment hash the index recorded
from chunk-verified bytes. On mismatch it falls back to `read_range`, which verifies every
touched chunk against its content id — returned bytes are always verified. A read whose
coalesced I/O is a single run executes on the calling thread.

**Search.**
- Visibility resolve for `Selector::Latest` without time filters is cached per key, tagged with a
  per-partition epoch tied to the store sequence; any store change invalidates it.
- `ns = "a,b,c"`: global BM25 over the union. Corpus statistics (`total_num_docs`,
  `total_num_tokens`, `doc_freq`) are summed over the partitions through Tantivy's
  `Bm25StatisticsProvider`, so scores equal those of one index over the union. Top-k is merged
  exactly: each partition returns its top `limit`; candidates scoring above the watermark (the
  highest last-score among partitions that returned a full page) are final; otherwise the page
  grows ×4. Partitions are searched in parallel and their pages concatenated in partition order
  before the merge, so results do not depend on scheduling. Ties order by score, then partition
  (sorted namespace name). Hits carry `ns`.
  Single-namespace queries are unchanged.
- Partition cache: an evicted partition still referenced elsewhere is revived (weak handle), never
  opened twice; cache misses are serialized (A5).
- Tantivy writer arena: 16 MiB per indexing thread (A6).

**HTTP.** The listener sets `TCP_NODELAY` (N1).


## 13. Phase 1.3 changes (see PHASE1.3.md, INVARIANTS.md, ENGINEERING.md)

**No change to the store format or the index format number.** Stores and indexes written by
Phase 1.2 open unchanged. Phase 1.2 binaries can read Phase 1.3 indexes: they ignore the new
`frags.ckpt` files and replay the side log, which stays complete and authoritative.

**Side-table checkpoints (`index/ns/<ns>/frags.ckpt`).** The per-namespace side table (keys,
fragment hashes, occurrences) has two generations. The base is an immutable, memory-mapped
checkpoint holding the side log up to a recorded length. The delta is in memory and holds the log
tail plus updates. Opening a partition validates the checkpoint's structure and header checksum,
checks its binding to the log (length and a hash of the 64 KiB before it), and replays only the
tail. Checkpoints are written after a committed update when the tail exceeds the policy
(≥ 256 KiB and ≥ ¼ of the log, or ≥ 4 MiB), and on first open of an index that has none. The
layout and rationale are in ENGINEERING.md §3, and the invariants are I-IX1…I-IX4.

**Partition cache.** Misses are single-flight *per namespace* (the Phase 1.2 global open lock
serialized unrelated opens). Evicted partitions are dropped outside the cache lock. Cache
statistics report opens, replay bytes, heap bytes and mapped bytes, also through `/v1/stats` and
`/metrics`.

**Update failure atomicity (E1) and crash idempotence (E2).** A failed partition update discards
the in-memory instance. Re-indexing after a crash skips versions the partition already committed.

**Measured effect** (scale store, 5.53M fragments, exact Phase 1.2 churn workload): partition
opens went from 64–440 ms to 1.2–3.9 ms (warm page cache) and 8–15 ms (cold page cache). Churn p95
went from 395.9 to 8.98 ms (median of 5 alternating reps), and peak RSS under churn from 1,007 to
241 MiB. Hit lists are identical to Phase 1.2.

## 14. Phase 1.4 changes (see PHASE1.4.md, INVARIANTS.md, CONCURRENCY.md, RESOURCE_MODEL.md, FAILURE_MODEL.md)

**No change to the store format, the index format number, or the checkpoint file format.**

**Compatibility.**
- A Phase 1.4 binary opens Phase 1.3 indexes. It reads the legacy `frags.ckpt` as a candidate
  (last in order).
- As index writer, its generation GC replaces the legacy file once a generation exists. Until
  then it keeps it, because it is the file in use.
- A Phase 1.3 binary opening a Phase 1.4 index ignores `frags.<len>.<nonce>.ckpt` files and
  replays the side log, which stays complete and authoritative. The cost is open time, never
  correctness.
- Mixing writers across versions on one directory is unsupported. A 1.3 writer takes no
  `WRITER.lock`.

**Checkpoint generations (`index/ns/<ns>/frags.{log_len:016x}.{nonce:016x}.ckpt`).**
- **Write sequence:** `create_new` temporary file, then fsync, then mark read-only, then rename
  to a fresh name (refused if the name exists), then fsync the directory.
- **Nothing that may be mapped is renamed over, truncated or rewritten.**
- **Load:** candidates are generations whose name length is ≤ the committed log length, newest
  first, then legacy, with at most 3 tried. The name must equal the header's `log_len`. Load is
  read-only.
- **Removal:** only the index writer deletes, keeping the generation in use (I-IX2, I-IX3a,
  I-IX6).

**One writer per index directory.** `index/WRITER.lock` (OS lock, `File::try_lock`). Any
other instance is read-only (I-IX5). `nmm search` from the CLI therefore never mutates an index
that `nmm serve` owns.

**Byte budgets.**
- `Budget` is strict with RAII `Charge`s.
- The partition cache admits an open by an estimated charge and corrects it to the measured
  charge after the open.
- It evicts only unpinned entries and keeps evicted-but-held partitions charged.
- It waits up to 100 ms for pins to be released, and then answers `Error::Busy` (HTTP 503).
- A separate writer budget reserves update working memory.
- Details: RESOURCE_MODEL.md.

**HTTP admission.** A bounded intake queue (`--queue-depth`, 256) and a queueing deadline
(`--deadline-ms`, 5000). Overload, deadline and budget refusals answer 503 with
`Retry-After: 1`. Connections are read by `tiny_http`'s thread pool, one thread per open keep-alive
connection. NMM builds against a vendored copy (`third_party/tiny_http`) whose pool fix keeps a
burst of new connections from waiting behind open ones (AUDIT H1). **Operational:** `serve`
does not run GC, and each commit writes a full manifest, so schedule `nmm gc` under
sustained writes (AUDIT O4).

**Code structure.** `nmm-index/src/cache.rs` (generic `PartCache<V>`, single flight, revive,
admission), `budget.rs`, `sync.rs` (Loom shim) and `nmm-core/src/fault.rs` (named fault points:
env `NMM_FAULT`, or thread-scoped in tests). Lock order: CONCURRENCY.md §2.

## 15. Phase 1.5 changes (see PHASE1.5.md, FORMAT.md, INVARIANTS.md, FAILURE_MODEL.md, RESOURCE_MODEL.md, RUNBOOK.md)

**Publication outcomes (R-5).** Every manifest records an operation id (`op`,
`writer/counter/random`). An error at or after the publication attempt no longer reaches the
caller as a bare I/O error. The store re-reads `manifest/<seq>` and compares the `op` to decide
between three outcomes (`store/outcome.rs`, a pure function):
- **committed:** the manifest carries our `op`.
- **aborted:** the sequence number is free, or another `op` holds it.
- **indeterminate:** the outcome is unknown. Examples: a failed directory sync after the link,
  or a remote read that cannot rule out an in-flight write.

On an object store a negative read is not final. Within the writer lease, the store re-drives
the *identical* conditional create once, which either lands or returns "exists". Then it decides
by reading. While an outcome is indeterminate, the `Store` refuses to publish anything else, and
`reconcile()` resolves it on the same instance without a restart. HTTP maps the outcomes to
200, 409/503 with `X-NMM-Outcome: aborted`, and 500 with `X-NMM-Outcome: indeterminate`.

**Merging small segments (R-9).** Each group commit adds at least one segment, and every
manifest lists every live segment, so cumulative manifest bytes grew quadratically with commits.
`Store::merge_segments` (planner in `maintenance.rs`) works as follows:
- It rewrites runs of adjacent small segments, in manifest order and tiered by size, into one
  segment, and publishes a new manifest.
- Merged records keep their original sequence numbers (record tags 4/5, readable since
  Phase 1.2), so as-of reads, versions and the index are unchanged.
- It changes no on-disk format (FORMAT.md change log).
- Inputs stay reachable through the superseded manifest for the GC grace period.

The RocksDB-style edit log with periodic snapshots was rejected: it would add a mutable,
rewritten artefact and a format change to a design built on immutable create-if-absent manifests
(RESEARCH.md R15-1).

**Maintenance in `serve` (R-9).** The writer thread does all merging, so no other thread changes
store state:
- after every `--merge-every-commits` (32) group commits;
- on a timed job every `--maintenance-secs` (10).

The maintenance thread writes catalog checkpoints, runs GC bounded by `--gc-max-deletes` (with
200 ms catch-up runs while deletions are deferred), and measures the store footprint (live vs
obsolete bytes). GC's grace period protects readers of superseded manifests and the uploads of
in-flight transactions. The writer lease is therefore kept below a third of the grace period,
and `serve` shortens the lease rather than accepting an unsafe grace. Storage admission refuses
writes with 507 below `--min-free-bytes` or above `--max-store-bytes`. AUDIT O4 ("serve does not
run GC") is closed.

**Bounded serving (R-11).** `tiny_http` (vendored, patches 2 and 3) adds the following:
- a connection cap with a canned 503 and `Retry-After`;
- an idle and I/O timeout per socket;
- accept-error back-off instead of ending the accept thread;
- fallible socket splitting and thread starts.

All of these are counted in `/metrics`. Every offered request is accounted for: served, rejected
by status (503, 507, 413), closed by timeout, or shed. The bounds table is in RESOURCE_MODEL.md
§6.

**Unchanged.** The one-writer `LOCK` file, immutable manifests and checkpoints, RAII budgets,
deterministic retrieval and byte-exact reads. One executable, no new crates.

## 16. Phase 1.6 changes (see PHASE1.6.md, PHASE1.6_PLAN.md, INVARIANTS.md)

No persistent format changes. Manifests, segments, checkpoints and index files are written
exactly as in Phase 1.5; `bench/p15/compat.py` still applies.

### 16.1 Split-phase merge

`Store::merge_segments` is now three steps, usable separately (`serve` uses them separately):

1. **`plan_merge(o)`.** Pure, no I/O. Takes the in-memory manifest and returns an immutable
   `MergePlan`, whose groups list their input segments by identity (`SegRef`: id, seq, bytes),
   not by position. It refuses options whose work bound cannot hold (§16.4).
2. **`prepare_merge(plan)`.** Builds one output segment per group from the members' immutable
   files and uploads it. It changes no store state, so it runs concurrently with commits. Its
   outputs are not referenced by any manifest until publication.
3. **`publish_merge(prepared)`.** Must be serialized with commits; in `serve` it runs on the
   writer thread. It reconciles any pending publication, enforces the writer lease (the first
   output upload must be younger than the lease, which keeps it younger than the GC grace
   period), validates and rebases every group against the **current** manifest, publishes the
   result through the same `publish` as a commit (R-5 outcomes unchanged), and installs it in
   memory (§16.2).

**Validation and rebase, and why they are correct.** A group is valid iff its members still
appear in the current manifest as one contiguous run, in the same order and with the same
`(id, seq, bytes)`. A valid run is replaced in place by the group's output; invalid groups are
dropped (`MergeReport::stale_groups`) and their outputs are left for GC.

- *Ordering.* The catalog is defined by applying a manifest's segments in order: records in
  segment order, and each chunk id resolving to its first occurrence. A commit only appends
  segments, and a merge only replaces a contiguous run with one segment that holds the run's
  frames and records in the same order. So between planning and publication, the run's
  position relative to every other segment is unchanged. Segments appended after planning come
  after the run, and segments before it are untouched. Replacing the run therefore yields the
  same catalog as merging on the current manifest would have. A compaction or another merge can
  replace a member. The run check then fails and the group is dropped, so no rebase happens
  across a non-append change.
- *Sequence numbers.* Output records carry explicit `orig_seq` values, as in Phase 1.5, so
  the output's own `SegRef.seq` (the members' maximum) affects nothing visible.
- *Reachability.* Before publication the inputs are referenced by the current manifest. After
  it, they are referenced by the superseded manifest for the GC grace period (P-2, unchanged).
  Outputs are unreferenced until publication and protected by lease < grace (S-G1). An input
  deleted under a stale plan (for example by GC after a compaction superseded it) makes
  `prepare_merge` fail with a read error. Nothing is published, and the plan is never trusted
  over the current manifest.

**Tests.** `model.rs` (split-phase case): plan, then sometimes a commit, sometimes a
compaction, then prepare, sometimes another commit, then publish. After every publication the
model observables and a deep `verify` are checked. 256 seeds: 111 groups published, 26 stale
groups dropped. The 10,000-seed campaign ran on the frozen candidate.

### 16.2 Installing a merge without a catalog rebuild

Phase 1.5 installed a merge with `refresh()`. Because the segment list was no longer a prefix
extension, this did a full catalog rebuild (checkpoint load, footer reads, every object
re-applied). Diagnostic a1 measured that rebuild at 85 % of the writer thread's merge pause
(10.0 s of 11.8 s over 47 merges, maximum 313 ms).

`State` now keeps an append-only **segment slot table**: `segs` holds keys, `Loc::seg` indexes
it, and `slots` maps each manifest position to its slot. `install_merge` performs these steps:
- it appends one slot per output;
- it rewrites `slots` for the replaced runs;
- it moves only the chunks whose current location is in a member slot to their first
  occurrence in the output (taken from the output footer kept by `prepare_merge`).

Objects and snapshots are unchanged by construction. Every other chunk location is untouched,
because slots are never renumbered. The result equals a full rebuild from the new manifest.
Stale slots are dropped by a full rebuild once they exceed `max(4096, 2 × live segments)`.
Installation took 0.16 ms at most in diagnostic b1 (49 merges, 8 ms in total).

### 16.3 Maintenance scheduling in `serve`

The writer thread no longer builds segments. The maintenance thread runs a **merge step**:
1. plan;
2. check that free space minus other reservations minus `--min-free-bytes` covers the planned
   input bytes, otherwise skip and count the skip;
3. reserve those bytes against write admission's free-space check (the logical
   `--max-store-bytes` budget still counts committed bytes, as in Phase 1.5);
4. prepare;
5. send `Job::Publish` to the writer and wait for the result;
6. release the reservation.

Steps run:
- every `--maintenance-secs`;
- after `--merge-every-commits` commits (polled every 100 ms);
- again within 10 ms while merge debt remains and the last step made progress.

Foreground writes wait only for publication (validation, one manifest create, in-memory
install). Each step's input is bounded (§16.4), so maintenance progress is bounded and cannot
starve. Diagnostic b1, under the same load as a1: the writer's maintenance maximum was 3.7 ms
(down from 313 ms), the write-queue wait maximum 18 ms (down from 312 ms), and PUT p99 11.5 ms
(down from 300.6 ms).

### 16.4 Planner bound

The bound is `min(segment_target, max_input_bytes)`. `MergeOptions::validate` requires it to
be ≥ 2 × `small_bytes`. Any two small segments total less than that, so `split` never needs to
exceed the bound to form a group of two. Every group therefore fits, and the per-call budget
holds with no "first group may exceed it" exception: the first group always fits. Property
test `every_group_and_every_call_respects_the_bound_without_exception` (2,000 random layouts)
checks the bound, the budget, and progress whenever an unbounded plan has work. `serve` refuses
invalid options at start.

### 16.5 Catalog checkpoints

- `load_checkpoint` uses the longest prefix of the newest checkpoint that matches the
  manifest, instead of failing on any divergence. A merge replaces a run near the tail, so the
  large old head stays covered (R-21: every reopen after a merge used to scan every footer).
- In `serve`, a checkpoint is written once `--checkpoint-every` (256) manifest segments are not
  covered by the newest checkpoint's valid prefix (`Store::checkpoint_uncovered`). Phase 1.5
  wrote one every 256 commits. That rule bounded reopen at ≤ 256 footer reads only because one
  commit added one segment; with merges, it rewrote all footers (≈ 30 MB on the scale store)
  every 256 commits. That was 77 % of all attributed write bytes in a1. The new rule keeps the
  same reopen bound. `NMM_CKPT_POLICY=commits` restores the old rule (arm control).

### 16.6 Indexing cost

- **Batching (C2).** The `serve` indexer runs `Index::update` at most once per 1 s window
  (`NMM_INDEX_BATCH_MS`, capped at 1000). Each update keeps its order: side log, fsync, then
  Tantivy commit. Measured freshness under the M1 mix: p99 1.10 s, max 1.11 s.
- **Update-sized writers (C1).** Tantivy writes one segment (about 7 files) per indexing thread
  that receives documents. Updates under 8 MiB of input now use one indexing thread (and one
  arena reservation); bulk updates keep `threads`.

Syscall attribution (`bench/p16/strace_attrib.py`) showed that, after C4 and C2, the remaining
write bytes were dominated by file churn (page-granular writes of small files and the metadata
blocks they dirty), not payload.

### 16.7 Deterministic ranking

Hits are ordered by **score descending, then the fragment's 128-bit BLAKE3 hash ascending**; for
cross-namespace queries: score, namespace, then hash. A partition holds one Tantivy document
per distinct fragment hash, so this order depends on no document numbering, segment layout,
merge history, thread count or namespace order (`nmm-index/src/rank.rs`).

- **Block-Max WAND is kept.** The pruning threshold handed to Tantivy is the running
  `limit`-th score minus a relative slack of 2^-12, so a document whose score could reach the
  boundary is always delivered.
- **Rescoring.** WAND adds per-term contributions in a data-dependent order. The exhaustive
  union scorer adds them in clause order. On 3-term queries the two differed by 1 ULP. Kept
  candidates are therefore rescored with the weight's plain scorer, and scores are the same
  whether or not pruning ran.
- **Reference collector.** `collector=reference` is exhaustive, sorts canonically and
  truncates. It is the specification. `collector=legacy` is Phase 1.5 `TopDocs`, kept for
  diagnostics only. `debug=1` adds per-partition BM25 statistics (segments, docs, tokens,
  per-term document frequencies) to a response.
- **Cause of V5.** Diagnostic d1 on the Phase 1.5 binary: all 73 of 280 differing lists were
  equal-score ties, including between two fresh rebuilds of the same store. There were no
  population, statistics or score differences. The default BM25 statistics are therefore kept.
- **Compatibility.** No index or schema change. The only visible change is the order among
  equal scores, and which equal-score hits fill the last slots. The relative order of distinct
  scores is unchanged.

### 16.8 Ranking compatibility contract (ADR-0001, 2026-12-12)

The owner accepted the Phase 1.6 change in equal-score order as an intentional compatibility
change. The canonical order is **score descending, namespace ascending, logical fragment hash
(BLAKE3-128) ascending**. Single-namespace queries apply the same rule with one namespace.
The following must not determine canonical ranking:

- physical document addresses;
- segment layout;
- commit batching;
- merge history;
- indexing thread order;
- the namespace order given in the query.

Relative to Phase 1.4 and Phase 1.5:

- the order of hits with distinct scores is unchanged;
- which equal-score hits are returned, and in what order, may differ.

Clients must not rely on the pre-1.6 equal-score order. Changing this order again requires a
new ADR. The acceptance criterion that enforces this contract is V6′
([ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md) §2, §4).


## 17. Phase 1 closure changes (see PHASE1_CLOSURE_PLAN.md, PHASE1_CLOSURE.md §0, INVARIANTS.md)

### 17.1 Group commit with per-operation isolation (D1, P0)

`nmm serve` stages every write of a batch into one transaction. Before the closure, an operation
that failed partway was reported, and the batch still committed. That is safe only when the
failure happens before any staging. A failure after staging can leave stale state in three
places:
- the transaction's staged-chunk map (`pending`);
- its open segment writer (a half-written frame);
- its sealed list (a segment sealed mid-PUT whose upload failed, together with the frames of
  earlier operations that were already in it).

Later operations deduplicated against `pending`. Their acknowledged objects then referenced
chunks that no durable segment held.

Now:
- `Txn` records the first failure after staging began (`poisoned`). It refuses every later
  operation and its own `commit` with `Aborted`.
- `Store::commit_group(ops, max_attempts)` is the batch API. A poisoned transaction is dropped,
  the failed operation is excluded with its error, and the remaining operations are staged again
  in a fresh transaction, which starts with fresh staging, versions and segment writer. This is a
  replay of the inputs; no transaction is cloned. The requests' bodies are already held by the
  batch, so the success path does exactly the work it did before.

Rejected alternatives:
- **Per-operation savepoints** (undo of `pending` entries and writer truncation). The earlier
  operations' frames in a segment whose upload failed are lost. A savepoint cannot restore them
  without rewriting those operations, which is a replay anyway, but with more state to get right.
- **Poison and fail the whole batch.** Safe, but it turns one bad request into a failure of up to
  4,096 unrelated ones.

### 17.2 Deep verify and the reference scan

`verify(deep)` now cross-checks catalog locations against footers (S-B2). A store damaged by D1
does not open. `nmm verify` then falls back to `Store::scan_references`, which applies the newest
manifest segment by segment, as `open` does, and lists every object version with missing chunks.

### 17.3 HTTP

- Single-range `Range` follows RFC 9110 (H-5).
- The write queue is bounded by the worker count, including timed-out jobs (H-4).

### 17.4 Test facilities

These change nothing unless configured:
- the `NMM_FAULT` action `delay<ms>`;
- the fault point `store.txn.stage_chunk`;
- `NMM_INDEX_CKPT_TAIL=min,max`, which sets the side-checkpoint policy, so that crash campaigns
  reach `index.ckpt.*` at high hit counts.
