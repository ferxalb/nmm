# NMM-01 — Core Optimization, Precision & Final Hardening Plan (Frozen)

- **Date:** 2026-12-12
- **Baseline commit:** `362b2e2` (`crates/` identical to Phase 1 Closure `2fe4771` / `e588f57`; verified `git diff 2fe4771..HEAD -- crates/` is empty).
- **Phase 1.6 comparator commit:** `07b6cc9` (`crates/` identical to `87ecf72`).
- **Host / Toolchain:** Darwin 25.6.0 x86_64, Intel Core i5-10400F @ 2.90 GHz (12 logical cores), 24 GiB RAM, APFS; pinned `rustc 1.99.0 (b940084d7 2026-09-28)`, `cargo 1.99.0`.
- **Baseline release binary (`362b2e2` / `2fe4771`):** `target/release/nmm`, sha256 `8233d73b526927ee67591c1689cfd643f46a82d7b8c8fe649198ae50a1d6b6cc` (macOS x86_64).
- **Contract:** [ACCEPTANCE_CONTRACT.md](ACCEPTANCE_CONTRACT.md), [ADR-0001](adr/ADR-0001-phase1.6-owner-decisions.md), [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md). No persistent-format change (`FORMAT.md`), no canonical ranking order change (`I-R1`), no weakening of checksums, durability barriers (`S-D1`–`S-D3`), isolation (`S-T1`), or resource bounds (`P-3`).
- **Frozen before** any production code edit in `crates/`.

> **Epistemic discipline:** Every claim below is tagged **[measured]** (directly observed on this host or archived in `bench-results/`), **[read]** (verified in primary paper, official docs, or locked dependency source), **[modelled]** (derived from analytical complexity or standalone model), or **[hypothesis]** (to be validated experimentally before acceptance).

---

## 1. Baseline Ground Truth & Frozen Workloads

### 1.1 Verified Baseline State (`2fe4771` / `362b2e2`)

- **[read]** Phase 1 Closure (#8) fixed three defects with regression tests:
  - **D1 (P0, S-T1):** per-operation isolation in group commits via `Txn::poisoned` and `Store::commit_group` (`crates/nmm-core/src/store.rs`), plus deep-verify catalog cross-check (`S-B2`) and `Store::scan_references`.
  - **D2 (H-5):** RFC 9110 single-range semantics in `serve::parse_range` (`crates/nmm-cli/src/serve.rs`).
  - **D3 (H-4):** bounded write queue (`write_queued <= --threads`) across timed-out writes (`crates/nmm-cli/src/serve.rs`).
- **[measured, archived Linux ext4]** Local engineering closure remains **INCOMPLETE** because **CL-GUARD** (15 ABBA reps of `r9_sustained.py`, 6,000 sequential 4 KiB PUTs, candidate vs `87ecf72`) failed: write p99 ratio **1.0601 [0.9231, 1.1127]** against margin `<= 1.10`, p50 ratio `1.026`, commits/s `0.975`, bytes written unchanged (`bench-results/phase1-closure/perf/gwp99-guard15.jsonl`). Official **G-WP99** vs Phase 1.4 `nmm-base16` passed (`0.898 [0.794, 0.994]`).
- **[measured, this host]** Isolated diagnostic probes (`bench/closure/tie_probe.rs`, `bench/closure/merge_model.rs`):
  - `tie_probe.rs` (40,000 equal-score matches, `limit=40`): fixed compaction visited `799,963,720` entries in `6,552,852 µs` (~6.55 s); adaptive compaction visited `115,234` entries in `1,125 µs` (~1.1 ms, **5,825×** fewer µs).
  - `merge_model.rs`: cadence 32 yields `65,470,464` modelled merge bytes, `153,704` manifest refs, peak 48 segments; cadence 128 yields `45,547,520` merge bytes, `426,059` manifest refs, peak 140 segments (break-even `73.15 B/ref`).
- **[measured, host environment]** External corpora (`bench-data/longmemeval_s_cleaned.json`, `bench-data/trajectories`, `bench-data/scale/*`) are absent from this local checkout and network access is disabled inside the standard sandbox; real Rust source (`source`) is constructible offline from the locked Cargo registry cache (`~/.cargo/registry/src/`). Real S3/R2 buckets, Linux ext4 production VMs, Windows hosts, physical power-loss rigs, and 24 h V1 endurance are unavailable locally and will be explicitly reported as pending external validation.

### 1.2 Frozen NMM-01 Workloads & Benchmark Harness (`bench/nmm-01/`)

All A/B benchmarks compare the frozen baseline (`362b2e2`, `nmm-base`) against the NMM-01 candidate (`nmm-cand`) in alternating ABBA order (`>= 5` reps; `>= 10` reps for high-variance write-latency studies), reporting medians/means, absolute delta, percentage change, and paired bootstrap 95% CI (10,000 resamples, seed 15, matching `bench/p15/pni.py`):

1. **W1 — Sequential Small-PUT Write Path (CL-GUARD / G-WP99 analog):** `nmm serve` receiving `N` sequential 4 KiB PUTs over keep-alive HTTP (macOS-compatible port of `r9_sustained.py` collecting `p50/p95/p99/p99.9`, `commits/s`, server CPU time, peak RSS via `getrusage`/`ps`, disk bytes, and `/metrics` phase/maintenance counters). Also executed as A/A (`base` vs `base`) and `07b6cc9` vs `2fe4771` to attribute CL-GUARD.
2. **W2 — Concurrent Group Commit:** `C` concurrent HTTP writers (8–16 clients) issuing 4 KiB PUTs to unique keys, measuring throughput (`PUT/s`), `p50/p95/p99`, mean group size, peak RSS, and server CPU.
3. **W3 — In-Process Storage Micro/End-to-End Suite (`bench/nmm-01/`):**
   - **W3a (Small PUTs & Commits):** 4 KiB, 16 KiB, 64 KiB, 256 KiB, 1 MiB `put_bytes` vs streaming `put`; measuring latency (`p50/p95/p99`), throughput, heap allocation counts/bytes (custom counting allocator test harness), peak RSS, and byte-exact equivalence.
   - **W3b (Manifest Encode/Decode):** `manifest::encode` across `0, 32, 256, 4096` segments (latency, allocations, byte-exact identity).
   - **W3c (Fragment Reads — Raw, Zstd, ZstdGroup):** `read_fragment` on incompressible (Raw), compressible (Zstd), and grouped (ZstdGroup) corpora measuring backend `read_ops`, `read_bytes` (read amplification), latency `p50/p95/p99`, and fallback verification.
   - **W3d (Bulk Ingest & Indexing on Real Rust Source Corpus):** Real crates from the locked Cargo registry (`source`), measuring ingest wall time, physical store size, compression/dedup ratios, `Index::update` wall time & backend read amplification, peak RSS, and deep `verify`.
4. **W4 — Search & Canonical Ranking Suite:**
   - **W4a (Real Source Corpus Queries — Cold & Warm):** 200+ single-term, multi-term OR, multi-term AND/exact, filtered, and cross-namespace queries comparing `Collector::Canonical` vs `Collector::Reference` (bit-identical score + canonical order check), `p50/p95/p99/p99.9`, CPU/query, peak RSS.
   - **W4b (Adversarial Tie & Broad-Query Stress):** Synthetic corpora with 1,000 / 10,000 / 40,000 equal-score fragments, near-boundary `1 ULP` / `SLACK` ties, multi-segment layouts, stale versions, namespace filters, and budget skips, measuring latency, peak candidate memory, and exact equivalence against `Collector::Reference`.
5. **W5 — Retrieval Quality & Precision Suite:**
   - Stratified multi-session QA corpus (modeling LongMemEval query classes: single-session recall, multi-session aggregation, repeated-fragment crowding, temporal/versioned updates, and abstention) + archived LongMemEval analysis (`bench-results/phase1-closure/accept/v6/lme-cand.json`), measuring Recall@k (any/all), Precision@k, evidence coverage at matched token budgets (512/1024/2048/4096 tokens), and 100% byte-exact citation verification.

### 1.3 Frozen Acceptance Criteria

An optimization is **ACCEPTED** only if ALL of the following hold:
1. **Zero correctness or format regressions:** All workspace tests pass (`cargo test --workspace --release` + `model` + `store` + `determinism` + `write_path` + new differential, property, fault-injection, power-loss, and concurrency tests). Encoded manifests, segments, chunk IDs, object roots, and default canonical hit lists (bit-exact `f32::to_bits()`, hash, reference, citations) are 100% preserved.
2. **All contract gates preserved:** G-WP99 / CL-GUARD write p99 upper 95% CI `<= 1.10` (target `< 0.90`), ingest P-NI upper 95% CI `<= 1.10`, stored bytes within `±0.1%`, compression/dedup ratios unchanged, V6′ exact canonical equivalence (`0` differences vs `Collector::Reference`), and bounded resources (`P-3`, `H-4`).
3. **Demonstrated net win:** Measurable improvement on target metric with 95% CI excluding regression on non-target metrics; otherwise rejected/reverted.

---

## 2. Primary-Source & Locked-Dependency Research

| Topic | Primary Source / Locked Dependency | Key Verified Technical Fact | Engineering Consequence |
|---|---|---|---|
| **FastCDC** | Xia et al., *FastCDC* (USENIX ATC 2016) **[read]**; `fastcdc 5.0.0` `src/v2020/mod.rs:379–382` **[read]** | `cut_gear_arr` checks `if remaining <= min_size { return (0, remaining); }` before any Gear hash scan. Cut points depend solely on bytes since the previous cut (`chunker.rs:4–5`). | For `put_bytes` with `0 < data.len() <= chunk_params.min`, output is provably 1 chunk `(0, data.len())`. For `data.len() > min`, chunking `&[u8]` directly in bounded batches yields identical cuts to `StreamChunker` with zero 16 MiB buffer allocation or copy. |
| **Block-Max WAND & Tantivy** | Ding & Suel (SIGIR 2011), Grand et al. (ECIR 2020) **[read]**; `tantivy 0.27.0` `weight.rs:49–62`, `boolean_weight.rs:677–711`, `term_weight.rs:118–141`, `block_wand_union.rs:148–265`, `block_wand_intersection.rs:19–120` **[read]** | `for_each_pruning` skips blocks/docs with `score <= threshold` (strict `>`). Multi-term `block_wand` sums matching term scores in pivot order (1 ULP drift vs plain union scorer). Single-term `block_wand_single_scorer` calls `scorer.score()` directly on the single `TermScorer`. | Keeping `threshold = below(kth) = s - |s|/4096 - MIN_POSITIVE` is mandatory so boundary ties are never pruned. Adaptive compaction eliminates quadratic `retain` without raising threshold past `below(kth)`. Bounded-heap exhaustive streaming fallback caps memory at `O(cap + limit)` while preserving exact canonical order and score bits. |
| **Zstd Context Reuse** | Zstd 1.5.7+ Manual **[read]**; `zstd 0.13.6` (`zstd-sys 2.2.0+zstd.1.6.0`) **[read]** | `zstd::bulk::compress` and `Decompressor::new()` allocate and destroy a full `ZSTD_CCtx`/`ZSTD_DCtx` (~1.2 MiB for level 3 `CCtx`) per call. Reusing a thread-local context eliminates per-call C heap setup while producing identical frames. | `SegmentWriter::finish` (`segment.rs:123`) and `parse_footer` (`segment.rs:243`) currently allocate fresh contexts on every single commit and footer read. Routing both through `codec.rs`'s thread-local `CCTX`/`DCTX` eliminates massive allocator churn on every commit and reopen. |
| **Allocator & Syscall Costs** | glibc `M_MMAP_THRESHOLD` (128 KiB default) & macOS `libmalloc` large-block VM allocation **[mem]** | Allocations `>= 128 KiB` (especially 1 MiB and 16 MiB) bypass thread caches and invoke `mmap`/`munmap` + page faults + TLB shootdowns. | Every single 4 KiB PUT in `r9_sustained.py` currently allocates + frees a **16 MiB** `StreamChunker` window (`store.rs:2527`) AND a **1 MiB** `BufWriter` (`segment.rs:69`) AND a ~1.2 MiB `ZSTD_CCtx` (`segment.rs:123`) — over **18 MiB** of transient allocation per 4 KiB write! |
| **BLAKE3 & Hashing** | `blake3 1.8.9` **[read]**; `crates/nmm-core/src/hash.rs:99–113` **[read]** | `Hash32` is already a uniformly distributed 256-bit BLAKE3 digest. `IdHasher::write` currently loops byte-by-byte in reverse over 8 bytes instead of a single little-endian `u64` load. | Direct `u64::from_le_bytes` on `&bytes[bytes.len()-8..]` removes loop overhead on every `IdMap`/`IdSet` chunk dedup lookup. |
| **Rayon Dispatch** | `rayon 1.12.0` **[read]**; `crates/nmm-core/src/store.rs:2539,2552` **[read]** | `par_iter().collect()` on a 1-element slice incurs Rayon join/splitter machinery and thread-pool checks for zero parallelism. | Guarding `batch.len() <= 1` / `todo.len() <= 1` with a direct serial path eliminates Rayon overhead on single-chunk writes. |
| **LongMemEval Retrieval** | Wu et al., *LongMemEval* (ICLR 2025, arXiv:2410.10813) **[read]**; `bench-results/phase1-closure/accept/v6/lme-cand.json` **[measured]** | NMM fragment BM25 outperforms session BM25 on context-budget evidence coverage (+38.7% relative at 1,024 tokens: `0.5706` vs `0.4114`), but trails session BM25 on session Recall@5 all (`0.8170` vs `0.8362`) and Recall@3 all (`0.7362` vs `0.7745`). | Fragment crowding from repeated hits in a single session can crowd out secondary evidence sessions. Opt-in session-diverse reranking (`max_per_key` / round-robin over canonical hits) should be evaluated separately while keeping default ranking bit-identical. |

---

## 3. Workstreams & Engineering Opportunities

### Workstream A — Correctness, Concurrency & CL-GUARD Resolution

#### Opportunity A1: CL-GUARD Investigation & Write-Path Attribution
- **Source & Current Behavior:** `crates/nmm-cli/src/serve.rs:482–567` (`writer_loop`, `commit_batch`), `crates/nmm-core/src/store.rs:2361–2420` (`commit_group`). Between `07b6cc9` and `2fe4771`, `commit_batch` switched from staging directly into `Txn` to building `ops: Vec<GroupOp>` (cloning `meta`), calling `Store::commit_group` (which allocates `failed`, `oks`, `g.ops` Vecs and clones `meta` again), then cloning `ns`/`key` per reply and building intermediate `serde_json::Value` trees.
- **Root Cause & Evidence:** **[measured, archived]** CL-GUARD failed at `1.0601 [0.9231, 1.1127]` on Linux ext4 with unchanged `write_bytes`/`wchar`. **[hypothesis]** Combination of (a) per-commit heap allocations/clones introduced in `commit_batch`/`commit_group` and (b) high host/fsync tail variance amplified by the 18+ MiB/commit allocator churn (`StreamChunker` + `BufWriter` + `ZSTD_CCtx`).
- **Diagnostic Protocol (before fixing):**
  1. Run controlled **A/A** on `362b2e2` vs `362b2e2` (10 paired reps of W1) to quantify host baseline spread and CI width.
  2. Run controlled **A/B** comparing `07b6cc9` vs `2fe4771` (10 paired ABBA reps of W1) on identical hardware/filesystem.
  3. Profile stage latencies (HTTP parse/enqueue → writer dequeue → `Txn` staging → `SegmentWriter::finish`/upload → `manifest::publish` → HTTP reply) on p50 vs p99 requests, plus batch size and allocation counts.
- **Proposed Implementation:**
  - Preserve 100% of `S-T1` isolation (`Txn::poisoned`, `Store::commit_group`, retry budget 4, `GroupOp` public API).
  - In `Store::commit_group`: eliminate redundant Vec allocations on single-op and multi-op batches (single `ops_out` Vec, lazy allocation of `failed` only when an error occurs, avoid extra `meta` clone when `attempts == 1` and only one attempt runs—Wait: `GroupOp` is `&[GroupOp<'_>]` so `meta` must be cloned into `PutRecord`, which is 1 clone instead of 2 when `serve.rs` doesn't pre-clone into `GroupOp`? Even better: in `serve.rs`, for `batch.len() == 1` we can still call `commit_group` OR pass owned `WriteOp` without double-cloning `meta`/`ns`/`key`! Specifically: `serve.rs` can move `ns`/`key` out of `r.op` instead of cloning, reuse `batch`/`publish` Vecs across iterations in `writer_loop` with a 64-entry capacity cap, and avoid double `meta.clone()` by moving `meta` into `GroupOp` via `std::mem::take`—if `commit_group` fails, `WriteReq` doesn't need `meta` for the reply!).
  - Combined with C1–C4 (eliminating 16 MiB window, 1 MiB `BufWriter`, `ZSTD_CCtx` churn, manifest clone), sequential 4 KiB PUT p50/p99 will drop far below `07b6cc9`.
- **Acceptance Criteria:** `write_path` and `model` S-T1 tests pass; W1 paired ABBA vs `07b6cc9` and vs `2fe4771` achieves upper 95% CI `<= 1.10` (target `< 0.90`) with zero lost writes.

#### Opportunity A2: Write-Queue Atomic Overshoot Hardening (`H-4`) & Defect Audit
- **Source & Current Behavior:** `crates/nmm-cli/src/serve.rs:752–756`:
  ```rust
  if ctx.write_queued.fetch_add(1, Ordering::Relaxed) >= ctx.write_queue_max {
      ctx.write_queued.fetch_sub(1, Ordering::Relaxed);
  ```
- **Root Cause:** Under concurrent overload, `nmm_write_queue_depth` can transiently read `> write_queue_max` between `fetch_add` and `fetch_sub`, violating strict monotonicity of the exported metric (`write_path.rs:209`).
- **Proposed Fix:** Replace with `fetch_update(Ordering::Relaxed, Ordering::Relaxed, |q| (q < ctx.write_queue_max).then_some(q + 1))`.
- **Additional Audit Checks:** Inspect `commit_group` multi-op same-key semantics (`[Delete, Delete]`, `[Put, Delete]`), `Txn::put_staged` poison boundaries on empty/small puts, `read_fragment` checked arithmetic on corrupt offsets, `install_merge` stale slot bounds, and `PartCache` eviction/budget accounting. Any confirmed defect gets a failing regression test before fixing.

#### Opportunity A3 (Amendment — Confirmed Defect on macOS / Low-NOFILE Hosts): `LocalBackend::handle` Descriptor Exhaustion (`EMFILE`)
- **Source & Current Behavior:** `crates/nmm-core/src/backend.rs:117–128` caches up to **4,096** open `File` descriptors (`if h.len() > 4096 { h.clear(); }`) regardless of the process soft `RLIMIT_NOFILE`.
- **Measured Failure:** **[measured, this host]** On macOS (`ulimit -n = 256`), `nmm-core::tests::store::concurrent_refresh_never_rewinds_or_corrupts_the_writer_state` fails on the unmodified baseline `362b2e2` with `Io(Os { code: 24, kind: TooManyOpenFiles, message: "Too many open files" })` after ~250 single-commit segments are read. The same bug triggers on any Linux container with default `ulimit -n 1024` once >1,024 segment handles are cached, and explains elevated descriptor counts during sustained runs (`PHASE1_CLOSURE_REPORT.md` §6).
- **Proposed Fix:**
  1. Compute a safe handle-cache limit at `LocalBackend::open` from Unix `getrlimit(RLIMIT_NOFILE)`: `cap = (soft_nofile / 4).clamp(16, 1024)` (e.g., `64` on macOS default `256`, `256` on Linux default `1024`, capped at `1024` on high limits).
  2. When inserting into `handles` at capacity, evict rather than growing unboundedly; and if `File::open` fails with `EMFILE`/`ENFILE` (raw OS error `libc::EMFILE`/`libc::ENFILE`), clear `handles` and retry `File::open` once!
  3. Add a dedicated regression test exercising >`cap` distinct segment reads under a low descriptor budget.

---

### Workstream B — Search Performance and Deterministic Ranking

#### Opportunity B1: Adaptive Compaction & Bounded-Memory Exhaustive Streaming Fallback in `rank::top`
- **Source & Current Behavior:** `crates/nmm-index/src/rank.rs:86–160`. Fixed trigger `compact_at = 2 * limit + 256`. When `keep.len() >= compact_at`, `kth` selects the `limit`-th score, computes `threshold = below(kth)`, and runs `keep.retain(|c| c.2 >= t)`. When `>= compact_at` documents tie within `SLACK` of the boundary, `retain` drops 0 entries and **every subsequent matching doc triggers another `O(keep.len())` selection + scan**, yielding **`O(N²)`** time and **unbounded `O(N)` memory**. Furthermore, segment-end compaction (`lines 127–131`) re-scans all of `keep` at every segment boundary.
- **Complexity & Resource Costs:**
  - Current worst-case (equal scores): `Θ(N²)` time, `Θ(N)` memory (`799.96M` visits / `6.55 s` at `N=40,000` **[measured]**).
  - Proposed: `O(N)` amortized compaction visits while `keep.len() <= fallback_cap`; if `keep.len() > fallback_cap`, abort pruned pass, drop `keep`, and run `streaming_canonical`: `O(N log limit)` worst-case time (with `O(1)` score-only fast reject when `score < heap.peek().score`), **`O(fallback_cap + limit)`** strictly bounded memory!
- **Proposed Implementation:**
  1. **Adaptive trigger:** Start `next_compact = initial` (`2 * limit + 256`). When `keep.len() >= next_compact`:
     - Compute `new_t = below(kth(&mut keep, limit))`; keep `threshold = threshold.max(new_t)` (monotone non-decreasing).
     - `keep.retain(|c| c.2 >= threshold)`.
     - If `keep.len() < initial`, reset `next_compact = initial` (ordinary queries keep tight WAND thresholds!).
     - Else (low-yield compaction due to ties): set `next_compact = keep.len() + initial.max(keep.len() / 2)` (geometric spacing -> amortized `O(N)`).
  2. **Bounded memory fallback:** Define `fallback_cap = (limit.saturating_mul(16)).max(16_384)` (internal helper `top_with_cap` allows testing at small caps like `32`/`64`). If after compaction `keep.len() > fallback_cap`, set `overflowed = true`, stop the pruned pass (no further pushes), drop `keep`, and call `streaming_canonical(searcher, weight, side, limit)`:
     - Uses a `BinaryHeap<WorstFirst>` of capacity `limit` ordered so `peek()` is the *worst* candidate under `canonical` (`score desc, hash asc, fno asc`).
     - For each alive `(doc, score)` from `weight.for_each`: if `heap.len() == limit && score.total_cmp(&heap.peek().unwrap().0.score) == Ordering::Less`, skip immediately without reading `col.first(doc)` or `side.frag_hash(fno)`!
     - Otherwise load `cand_of(side, &col, doc, score)` and if `heap.len() < limit` push, else if `canonical(&c, &worst) == Ordering::Less` replace root (`*heap.peek_mut().unwrap() = WorstFirst(c)`).
     - Finalize with `heap.into_sorted_vec()` (exact canonical order!).
  3. **Segment-end compaction:** Only compact at segment end if `keep.len() >= limit` AND `keep.len()` grew since the last compaction (or `threshold == NEG_INFINITY`), avoiding repeated full-buffer scans across many segments when ties dominate.
- **Alternatives Considered:**
  - *Raising threshold to exact `kth` without slack:* **Rejected** — violates `I-R1` because Tantivy's `score > threshold` drops equal-score ties with smaller BLAKE3 hashes and 1-ULP WAND rounding differences.
  - *Always running streaming canonical heap without WAND:* **Rejected** — loses 2–3× Block-Max WAND speedup on normal skewed queries.
- **Risks & Failure Modes:** Triggering fallback too aggressively could add a second traversal on moderately broad queries. Setting `fallback_cap = max(16 * limit, 16_384)` (~192 KiB) ensures normal queries (typically `< 1,000` kept docs) never trigger fallback, while adversarial tie storms cap memory strictly.
- **Correctness Oracle & Acceptance:** Differential tests comparing `rank::top` (both normal cap and forced small caps `16/64/256`) against `rank::reference` across: all-equal scores, near-boundary `1 ULP` and `SLACK` ties, broad OR, multi-segment indexes, alive bitsets/stale versions, namespace filters, budget skips, and increasing `k`. Every score bit (`to_bits()`), ordered identity, citation, and truncation flag must match **100% exactly**.

#### Opportunity B2: Search Loop Cleanup (`nmm-index/src/lib.rs`)
- **Source & Current Behavior:**
  - `search_multi` (`lib.rs:1708–1709`) clones `q: Query` and `ns: String` on every candidate inside the inner loop even when `resolve_latest_cached` succeeds and `qq` is never used.
  - `search` (`lib.rs:1313–1316`) and `search_multi` (`lib.rs:1765–1768`) format fragment hashes via `h.iter().map(|b| format!("{b:02x}")).collect()` (16 temporary `String` heap allocations per hit).
- **Proposed Fix:** Construct `qq` lazily only in the `None =>` slow-path branch; add a tiny stack-buffered `hex16(&[u8; 16]) -> String` helper (1 allocation of 32 bytes).
- **Risk:** Negligible; identical output verified by `determinism.rs` and search tests.

---

### Workstream C — Storage and Memory Efficiency

#### Opportunity C1: Zero-Copy Borrowed-Slice Fast Path for `Txn::put_bytes` (`store.rs`)
- **Source & Current Behavior:** `crates/nmm-core/src/store.rs:2806–2808` delegates `put_bytes` to `self.put(ns, key, &mut &data[..], meta)`, which invokes `StreamChunker::with_buffer(..., 16 << 20, ...)` (`chunker.rs:49–55`). Every transaction with `put_bytes` allocates a **16 MiB zeroed `Vec<u8>`** (4,096× ratio for a 4 KiB PUT!), copies `data` into it, and dispatches Rayon `par_iter()` even for 1 chunk.
- **Root Cause & Evidence:** **[read]** `fastcdc 5.0.0` `src/v2020/mod.rs:379–382` returns `(0, remaining)` immediately whenever `remaining <= min_size`. `chunker.rs:135` proves `FastCDC::with_level` on `&[u8]` yields identical boundaries to `StreamChunker`.
- **Proposed Implementation:**
  - Refactor shared staging/finalization logic cleanly inside `Txn` (zero duplication of poisoning, version assignment, idempotency check, dedup, `fault::hit("store.txn.stage_chunk")`, sealing, or record creation).
  - In `Txn::put_bytes`:
    1. Validate `ns`, `key`, `check_poisoned()`, wrap `put_bytes_staged` with `self.poison(r)`.
    2. **Empty slice (`data.is_empty()`):** 0 chunks, skip chunker/window completely.
    3. **Small slice (`0 < data.len() <= chunk_params.min as usize`):** Single borrowed chunk `&data[..]` — direct keyed BLAKE3, dedup check against `committed ∪ pending`, single-thread `codec::compress` if new, `fault::hit("store.txn.stage_chunk")`, `writer.append`, `pending.insert`, `root.push`, `seal` if full. **Zero 16 MiB allocation, zero memcpy, zero Rayon dispatch.**
    4. **Larger slice (`data.len() > chunk_params.min as usize`):** Run `FastCDC::with_level(data, ...)` directly on borrowed `data` in bounded `<= 16 MiB` batches (matching `StreamChunker`'s bounded compressed-output memory!), sharing the exact same batch-staging helper as `put_staged`.
  - Also in `put_staged` (streaming `Read` path): skip `par_iter()` when `batch.len() == 1` / `todo.len() == 1`.
- **Correctness Oracle:** Differential test comparing `put_bytes` vs `put(&mut &data[..])` at sizes `0, 1, 63, 64, min-1, min, min+1, avg, max-1, max, max+1, 2*max, 18 MiB`, custom namespace policies, repeated keys, duplicates, failed uploads (`backend.put_file.before_rename`), `store.txn.stage_chunk` faults, retries, reopen, and snapshots — asserting identical ordered chunk IDs, chunk lengths, object roots, version metadata, and readback.

#### Opportunity C2: Reuse Thread-Local Zstd Contexts in `segment.rs` (`SegmentWriter::finish` & `parse_footer`)
- **Source & Current Behavior:**
  - `crates/nmm-core/src/segment.rs:123`: `zstd::bulk::compress(records, 3)?` creates and frees a fresh `ZSTD_CCtx` (~1.2 MiB) on **every single commit/merge/compaction segment seal**.
  - `crates/nmm-core/src/segment.rs:243`: `zstd::bulk::Decompressor::new()?.decompress_to_buffer(rc, &mut out)` creates and frees a fresh `ZSTD_DCtx` on **every single footer parse**.
- **Proposed Implementation:** Add `codec::compress_zstd(data: &[u8], level: i32) -> Result<Vec<u8>>` using `codec.rs`'s existing thread-local `CCTX`, and replace `parse_footer`'s `Decompressor::new()` with `codec::decompress_into(Codec::Zstd, rc, &mut out)` (reusing thread-local `DCTX`). Wait: check `MAX_FRAME` vs `MAX_RECORDS`! `records` in a segment can be up to `MAX_RECORDS = 1 GiB` whereas `codec::decompress_into` caps at `MAX_FRAME = 16 MiB`! Good catch — add `codec::decompress_zstd_raw(src: &[u8], dst: &mut [u8]) -> Result<usize>` reusing `DCTX` without imposing the 16 MiB chunk cap (since `parse_footer` enforces `MAX_RECORDS` right above line 243)!
- **Expected Benefit:** Eliminates ~1.2 MiB C-heap allocation/deallocation per commit and ~128 KiB per footer decode; exact same zstd level 3 frame format.

#### Opportunity C3: Right-Sized `SegmentWriter` `BufWriter` (`segment.rs:69`)
- **Source & Current Behavior:** `SegmentWriter::create` allocates `BufWriter::with_capacity(1 << 20, f)` (1 MiB) for every segment, even 4 KiB commits, triggering `mmap`/`munmap` on every commit.
- **Proposed Implementation:** Reduce default `SegmentWriter::create` `BufWriter` capacity to `64 << 10` (64 KiB, well under `mmap` threshold while still issuing efficient 64 KiB writes for large 64 MiB segments). Benchmark both 4 KiB sequential commits and 64 MiB bulk ingest; revert or adapt if large-segment ingest regresses.

#### Opportunity C4: Single-Buffer `manifest::encode` (`manifest.rs:46–53`)
- **Source & Current Behavior:** `manifest::encode` serializes into `body: Vec<u8>`, then calls `let mut out = body.clone();` before appending `\n<blake3 hex>\n`.
- **Proposed Implementation:** Pre-size `let mut out = Vec::with_capacity(128 + m.segments.len() * 88 + 66);`, call `serde_json::to_writer(&mut out, m).expect("manifest serializes");`, hash `let digest = blake3::hash(&out);`, `out.reserve(66); out.push(b'\n'); out.extend_from_slice(digest.to_hex().as_bytes()); out.push(b'\n');`.
- **Correctness Oracle:** Byte-for-byte identity test against the legacy encoder across empty `op`, populated `op`, escaped IDs, and `0 / 32 / 256 / 4096` segments.

#### Opportunity C5: Direct Raw Subrange Reads & Bounded Scratch Reuse in `Store::read_fragment` (`store.rs:1870–1907`)
- **Source & Current Behavior:** `read_fragment` reads the entire stored chunk frame (`l.clen` bytes, up to 256 KiB) into a newly allocated `src: Vec<u8>` even when `l.codec == Codec::Raw`, then slices `[frame_lo..frame_hi]` (~400–2048 B). It also allocates fresh `src` and `scratch` `Vec<u8>` on every call, and re-reads/re-decompresses the same `ZstdGroup` frame twice when a fragment straddles a chunk boundary inside one group frame.
- **Proposed Implementation:**
  1. For `Codec::Raw`: validate `l.inner == 0 && frame_lo <= frame_hi && frame_hi <= l.clen as u64`, compute `read_off = l.off.checked_add(frame_lo)?`, extend `out` by `(frame_hi - frame_lo)` and `backend.read_at(seg, read_off, &mut out[old_len..])` directly into `out`.
  2. For `Codec::Zstd` / `Codec::ZstdGroup`: reuse thread-local `(src, scratch)` buffers with a capacity cap (e.g., `256 KiB` retained after call; if a call grew a buffer past 256 KiB, shrink/drop back to 256 KiB via a drop guard so workers never retain multi-MiB memory!).
  3. Coalesce consecutive chunks in `locs` that share `(seg, l.off)` with `Codec::ZstdGroup`: read the group frame once and decode up to the maximum needed `frame_hi` once!
  4. Keep fragment BLAKE3 check and `read_range` fallback 100% intact.
- **Correctness Oracle:** Extend `p12_audit.rs::read_fragment_is_exact_and_verified_for_every_codec` to verify backend `read_bytes` reduction on Raw chunks, short reads, offset overflow / corrupt metadata fallback, cross-chunk spans inside Raw/Zstd/ZstdGroup, and bit-flip corruption detection.

#### Opportunity C6: Eliminate Redundant Output Footer Re-read in `Store::prepare_merge` (`store.rs:1422–1491`)
- **Source & Current Behavior:** `prepare_merge` allocates a new `area: Vec<u8>` per input segment and, right after `w.finish(...)` + `put_file`, calls `self.read_footer(&segment::segment_key(&id), &id)?` — re-reading the just-written segment from disk, re-hashing its footer, and re-decompressing all merged records solely to pass `footer.id` and `footer.entries` to `install_merge`.
- **Proposed Implementation:** Add `SegmentWriter::finish_with_entries` (keeping `finish` public API unchanged) returning `(path, id, len, entries)`, build `Footer { id, entries, records: Vec::new(), file_len: len }` in memory (since `install_merge` only inspects `footer.id` and `footer.entries`), and reuse a single `area: Vec<u8>` across member segments in the merge loop.
- **Correctness Oracle:** Storage reference model (`model.rs` split-phase merge steps) + merge/reopen deep verify tests confirming identical in-memory `State` and on-disk segments.

#### Opportunity C7: Eliminate Double First-Chunk Read/Decompress/Hash in `Index::update_partition` (`nmm-index/src/lib.rs:958–963`)
- **Source & Current Behavior:** For every object indexed, `update_partition` calls `store.read_range(o, 0, 8192)?` to run `looks_like_text(&head)`, discards `head`, and then calls `store.read_to(o, &mut data)?` — reading, decompressing, and BLAKE3-verifying the entire first chunk (or 4 MiB group frame) **twice**!
- **Proposed Implementation:** Read chunk 0 once (if `o.chunks.is_empty()`, handle empty; if `o.chunks.len() == 1`, read entire object into `data` via `read_chunks_into` and check `looks_like_text(&data[..data.len().min(8192)])`; if `o.chunks.len() > 1`, read `o.chunks[0]` once, check `looks_like_text` — and if chunk 0 is `< 8192` bytes, read enough initial chunks to cover `8192` bytes — then reuse those already-verified bytes as the prefix of `data` and read only the remaining chunks!).
- **Correctness Oracle:** Identical `UpdateStats`, `fragments`, `occurrences`, side log, and search results on mixed text + binary + tiny-chunk + multi-chunk + grouped-frame corpora; verify backend `read_bytes` drops ~50% on single-chunk corpora.

---

### Workstream D — Retrieval Precision and Capability

- **Source & Current Behavior:** `crates/nmm-index/src/lib.rs` (`Query`, `search`, `search_multi`), `crates/nmm-cli/src/bench.rs` (`longmemeval`).
- **Diagnostic Question:** On LongMemEval (`lme-cand.json`), NMM's fragment BM25 beats session BM25 on context-budget evidence coverage (`0.5706` vs `0.4114` at 1,024 tokens) but trails on session Recall@5 all (`0.8170` vs `0.8362`) and Recall@3 all (`0.7362` vs `0.7745`). Is this due to (a) repeated/multiple fragments from one long session crowding out other relevant sessions, or (b) relevant sessions missing from the top-N candidate pool?
- **Proposed Evaluation & Opt-In Capability:**
  - Keep default `Query` behavior **100% unchanged** (bit-identical canonical ranking, `V6′` preserved).
  - Add an **opt-in** per-key diversity cap on `Query` (`max_hits_per_key: Option<usize>`, default `None`, exposed via optional `--max-per-key` CLI / `max_per_key` HTTP query param) that caps delivered hits per `(ns, key)` while walking the exact canonical candidate stream (and widens candidate limit if needed, preserving canonical order, token budget semantics, and exact citations!).
  - Build a reproducible stratified retrieval-precision benchmark in `bench/nmm-01/` testing:
    1. Multi-session queries with repeated fragments (crowding vs diversity);
    2. Single-session deep evidence queries (ensuring no regression when `max_per_key` is off, and measuring trade-off when on);
    3. Temporal/versioned update queries (`Selector::Latest` vs `AsOfSeq`/`AsOfTime` + stale-version exclusion);
    4. Exact-match and abstention queries;
    5. Exact citation byte-verification (`100%` byte-exact).
  - Report paired gains/losses by query class. Note LongMemEval full 500-question rerun as pending external dataset download unless `bench-data/longmemeval_s_cleaned.json` is provided.

---

### Workstream E — Additional Overlooked Opportunities

1. **`IdHasher::write` (`crates/nmm-core/src/hash.rs:104–111`):** Replace 8-iteration reverse byte loop with direct `u64::from_le_bytes` on the last 8 bytes when `bytes.len() >= 8` (fallback to byte loop if `< 8`). Hot path for every chunk dedup lookup in `State::chunks`, `Txn::pending`, and `IdSet`.
2. **`NsSide::write_checkpoint` (`crates/nmm-index/src/side.rs:790–793`):** Count base occurrences in `O(1)` via `b1 - b0` instead of iterating every occurrence record twice during checkpoint serialization.
3. **Warning cleanup (`crates/nmm-core/tests/model.rs:524`):** Remove unused `mut` on `fresh` closure to keep workspace compilation warning-free.
4. **Merge cadence (`maintenance.rs`):** Per `merge_model.rs` analysis, changing `--merge-every-commits` trades segment rewrite bytes for manifest references (break-even `73.15 B/ref`); keep default `32` unchanged unless end-to-end measurement justifies otherwise.

---

## 4. Execution Order & Verification Strategy

To respect host thermal constraints (sequential builds with `-j 4`, bounded test threads, no overlapping heavy jobs) and maintain strict scientific attribution:

1. **Freeze baseline & run CL-GUARD attribution (Workstream A):**
   - Preserve baseline `362b2e2` binary; build `07b6cc9` in a temporary worktree for clean head-to-head A/A and A/B attribution of CL-GUARD.
   - Measure stage latencies and verify root causes.
2. **Implement Workstreams A + C (write/storage efficiency & hardening):**
   - A2 (`write_queued` CAS), A1 (`commit_batch` / `commit_group` allocation cleanup), C1 (`put_bytes` borrowed-slice fast path), C2 (zstd context reuse in `segment.rs`), C3 (`SegmentWriter` 64 KiB `BufWriter`), C4 (`manifest::encode` single buffer), C5 (`read_fragment` raw subrange + bounded scratch reuse + group coalescing), C6 (`prepare_merge` no redundant footer read + buffer reuse), C7 (`Index::update_partition` no double first-chunk read), E1 (`IdHasher`), E2 (`side::write_checkpoint` O(1) base occ count), E3 (warning fix).
   - Add targeted unit, differential, property, and fault-injection regression tests for every change.
3. **Implement Workstream B (search ranking & `rank::top`):**
   - Adaptive compaction + bounded-memory exhaustive streaming fallback + `search_multi` / hex cleanup.
   - Add exhaustive differential tests against `rank::reference` (all-equal scores, adversarial ties, forced small caps, multi-segment, stale versions, budget skips, increasing `k`).
4. **Implement & evaluate Workstream D (retrieval precision):**
   - Add opt-in `max_hits_per_key: Option<usize>` (default `None`), evaluate on stratified precision/recall/diversity/temporal/citation benchmark.
5. **Full verification & paired A/B benchmarking:**
   - Run full workspace release tests (`nmm-core`, `nmm-index`, `nmm-cli`, `model`, `store`, `determinism`, `write_path`, `power_loss`, `s3_emulated`, `reconcile`).
   - Run all frozen paired ABBA benchmarks (W1–W5) comparing baseline `362b2e2` (and `07b6cc9` for CL-GUARD) against NMM-01 candidate; compute bootstrap 95% CIs; record raw results in `bench-results/nmm-01/`.
6. **Documentation:**
   - Write `docs/NMM-01.md` and `docs/NMM-01_REPORT.md` with full comparison tables and independent verdicts (1–6).
   - Update `docs/ARCHITECTURE.md`, `docs/REGRESSIONS.md`, `docs/INVARIANTS.md`, `docs/RESOURCE_MODEL.md`, and `docs/HISTORY_TRACKER.md` per `AGENTS.md`.
