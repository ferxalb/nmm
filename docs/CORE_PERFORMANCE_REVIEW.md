# Core performance review at 2fe4771

## Release decision first

PR #8 supersedes the Phase 1.6 candidate. Use the [closure report](PHASE1_CLOSURE_REPORT.md),
[acceptance matrix](../bench-results/phase1-closure/acceptance.json) and
[external handoff](EXTERNAL_VALIDATION_HANDOFF.md). The recorded Linux binary came from
e588f57. This review did not reproduce its digest. Keep the candidate frozen.

The answer to “is everything fixed?” is no. The following specific failures have regression coverage.

- D1. A failed segment upload left pending dedup references usable by later writes. In
  [Store::commit_group](../crates/nmm-core/src/store.rs) a poisoned transaction is discarded
  and surviving operations are restaged with bounded retries. Preserve this even if allocations
  show up in profiles. Old missing bytes require recovery from another copy. The reference scan
  diagnoses affected versions. See [legacy evidence](../bench-results/phase1-closure/d1/legacy-effects.txt).
- D2 and D3. [HTTP handling](../crates/nmm-cli/src/serve.rs) fixes suffix and unsatisfiable
  ranges and retains queue accounting across client timeouts. Keep the [write path tests](../crates/nmm-cli/tests/write_path.rs)
  and measure rejected requests alongside throughput. A request count alone does not measure resident bytes.

## 1. Resolve write latency before changing the release

[Original analysis](../bench-results/phase1-closure/perf/gwp99-guard15-analysis.md)
and [raw rows](../bench-results/phase1-closure/perf/gwp99-guard15.jsonl), Linux ext4, 4 vCPU,
6,000 sequential 4 KiB writes per arm. Recalculation by pairing adjacent rows by rep
and grouping by first label gives the following median of per-run p99 values in ms.

| First arm | Pairs | Phase 1.6 | Closure | Closure faster in |
| --- | ---: | ---: | ---: | ---: |
| Phase 1.6 | 8 | 3.9545 | 3.805 | 3 |
| Closure | 7 | 3.490 | 3.698 | 1 |
| All | 15 | 3.561 | 3.775 | 4 |

Exploratory splits are small and cannot identify causation. A4 still fails at 1.0601
[0.9231, 1.1127] against 1.10. G-WP99 passed against the older Phase 1.4 comparator.
Do not pool these comparisons.

Proposed diagnostic, separate from acceptance. Freeze host, workload, run count and analysis
before starting. Repeat the same 15 paired blocks with the same Phase 1.6 binary in both slots
on disposable stores. Record run position, CPU scheduling delays and disk sync distributions.
Then profile both versions in separate diagnostic runs. Time enqueue to dequeue, staging,
segment flush, manifest publication and response separately **on the same slow requests**.
Compare the slowest 1% with typical requests, tracking batch size, retries and allocation counts.
If A/A has similar spread, control host variability before attributing a regression. A/A cannot
clear A4 by itself. If staging dominates, test reuse of per-batch vectors with a capacity cap.
Never bypass sync, poisoning or queue accounting. B2 is a separate external search gate.

## 2. Highest-confidence algorithmic opportunity

[rank::top](../crates/nmm-index/src/rank.rs) compacts at 2 × limit + 256. When all scores tie,
retain removes nothing and every subsequent callback selects and scans again. For one segment
with n ≥ 336 matches and limit 40, retain alone visits (n + 336)(n − 335)/2 entries.
This is quadratic even if selection were free. Both search paths use this collector.
The pinned [Tantivy Weight source](https://docs.rs/crate/tantivy/0.27.0/source/src/query/weight.rs)
was checked in the local Cargo registry. Its default pruning loop uses strict greater-than.
Raising the threshold to the exact boundary can discard better hash ties.

[Isolated Rust probe](../bench/closure/tie_probe.rs), rustc 1.99.0, x86_64 Intel i5-10400F,
median of five in-process iterations, fixed arm first, all scores 1.0. Each run asserts
every candidate survives. The adaptive arm waits for max(336, survivors / 2) more entries.

| Matches | Fixed / adaptive retain visits | Fixed / adaptive median µs |
| ---: | ---: | ---: |
| 10,000 | 49,948,720 / 21,955 | 138,850 / 143 |
| 20,000 | 199,953,720 / 50,657 | 546,368 / 222 |
| 40,000 | 799,963,720 / 115,234 | 2,215,334 / 413 |

```sh
d=$(mktemp -d)
rustc --edition 2024 -O bench/closure/tie_probe.rs -o "$d/probe"
"$d/probe"
```

This excludes index traversal, end-of-segment compaction, rescoring, sorting and I/O.
Tie prevalence in production is unknown. No link to B2 is established.
Instrument delivered candidates, retained length, compactions, segment count and rescore time
first. Delaying compaction can increase ordinary-query work and peak memory. Test the adaptive
trigger only after a low-yield compaction, keep thresholds monotone and preserve slack.
Also measure repeated scans at segment boundaries.

For lower memory, independently test switching to exhaustive streaming canonical selection
when the retained buffer exceeds a measured cap. Discard partial results, restart from the
first segment with the plain scorer, keep the worst of the best limit candidates at the root
of a bounded heap using the existing total comparator, then sort survivors. This bounds
candidate storage to O(cap + limit) at the cost of a second traversal. Never cut ties before
canonical scoring. Include all-equal and near-boundary scores, broad OR, multiple segments,
namespace filters, stale versions, budget skips and increasing k. Compare every score bit,
ordered identity, citation and truncation flag against exhaustive results.

The [R-23 diagnostic](../bench-results/phase1-closure/r23/fresh/ANALYSIS.md) provides
a stronger lead for cold searches. One first run read 824 MB at p95 12.4 ms versus
6.5–6.9 ms warm. Another first run read nothing at 6.9 ms. Historical B2 lacks I/O
telemetry. Split faults and physical bytes by index traversal versus fragment fetch
before selecting a cache strategy. Charge any prewarming to startup time and RSS.

## 3. Reduce read amplification without changing storage

[Store::read_fragment](../crates/nmm-core/src/store.rs) reads the full stored frame before
checking Raw. Measure requested versus backend bytes by codec and backend. For Raw only,
validate extents against stored length and checked offset arithmetic, then read the subrange
directly into output. Keep the existing fragment hash check and whole-chunk fallback.
Test short reads, corruption, cross-chunk ranges and grouped compression. Count remote GETs
as well as bytes. Skip this optimization if raw reads are rare or backend caching already
eliminates the cost. For compressed frames separately test query-local scratch reuse with
a capacity cap. Avoid retaining large buffers across workers.

## 4. Protect quality and evaluate improvements separately

The [closure campaign §5](PHASE1_CLOSURE_REPORT.md) records 1,200 identical query results
and 2,914 exact citations. Byte accuracy measures provenance. Relevance requires independent
labels. [LongMemEval §8](BENCHMARKS.md) historically reports Recall@5 all of 0.817 for NMM
and 0.836 for session BM25. Test whether relevant sessions are absent from the candidate
pool or crowded out by repeated fragments. For the latter, evaluate optional session-diverse
reranking on a development split, then compare held-out precision@k on judged results,
recall any/all and evidence coverage at identical token budgets. Report paired losses
by query class. Keep default ranking unchanged. Do not treat unjudged fragments as negatives.

For each speed arm record p50/p95/p99, CPU/query, peak RSS, allocations and backend bytes
on matched cold and warm runs. Preserve [acceptance rules](ACCEPTANCE_CONTRACT.md),
including V6′, freshness and maintenance. Reject any default-path result drift.
The closure source corpus pin differed (M5), so record identical manifests for both arms.

```sh
cargo test --release -p nmm-index --test determinism
cargo test --release -p nmm-core --test p12_audit read_fragment_is_exact_and_verified_for_every_codec
cargo test --release -p nmm-cli --test write_path
cargo test --workspace --release
```

These are future implementation checks. This review ran the isolated probe and reanalyzed
archived rows only. No gate was rerun.

## 5. Storage follow-up on 2026-12-12

### First CPU and memory experiment — small in-memory PUTs

[Txn::put_bytes → put_staged](../crates/nmm-core/src/store.rs) feeds a slice through
Read. A new transaction starts with an empty window. [StreamChunker](../crates/nmm-core/src/chunker.rs)
requests a 16 MiB zeroed vector even for the first 4 KiB PUT, copies the input into it
and recycles it within that transaction. This is a 4,096× logical buffer-to-input ratio.
Lazy page allocation makes it unsafe to infer physical memory or latency from that ratio.

The [original FastCDC paper](https://www.usenix.org/conference/atc16/technical-sessions/presentation/xia)
describes skipping sub-minimum cut points. The decisive evidence here is the locked
fastcdc 5.0.0 source, src/v2020/mod.rs lines 379–382. At or below min_size the cut
returns the entire remaining slice. Default NMM min is 16 KiB.

Prototype one borrowed chunk for **0 < len ≤ effective namespace minimum** in put_bytes.
Share the staging implementation and poison wrapper. Keep root and chunk hashing, dedup
against pending and committed chunks, codec choice, records, versions and fault hooks intact.
Leave empty, streaming and larger inputs on today's path. Avoid duplicating transaction logic.
Compare against put on the same bytes at 0, 1, min−1, min, min+1 and custom policies.
Include repeated keys, duplicates, failed uploads, retries, reopen and snapshot reads.
Compare ordered chunk IDs, lengths, roots, version metadata under a fixed clock and readback.
Measure allocations, page faults, RSS and staging CPU for single and grouped commits.
Drop the specialization if the allocator already makes this cheap and end-to-end gains vanish.

### Second CPU experiment — remove a copy at publication

[manifest::encode](../crates/nmm-core/src/manifest.rs) clones the entire JSON body before
appending its checksum. Hash the serialized vector first, retain the digest, then append
LF, 64 hex bytes and LF to that same vector. [Vec::reserve](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.reserve)
can still grow the allocation. Test [serde_json::to_writer](https://docs.rs/serde_json/latest/serde_json/fn.to_writer.html)
with a capacity estimate only if growth matters. Compare exact bytes against the old encoder
for legacy empty op, populated op, escaped IDs and 0/32/256/4096 segments. Keep the
[commit protocol](ARCHITECTURE.md) and conflict reconciliation unchanged. This removes
an explicit copy but saves zero persisted bytes. Neither shared path explains a PR-specific
regression without further evidence.

### Disk and maintenance — test before tuning

In the 30 archived A4 rows linked in §1, both arms recorded zero checkpoints and zero
GC segment deletions throughout the sampled endpoints. Candidate median merge output
was 54,600,007 bytes for 24,576,000 payload bytes. Median obsolete bytes reached
56,018,248 versus 25,321,268 live. These endpoint counters cannot establish a leak,
physical write attribution or steady state. The earlier [Phase 1.6 §1–2](PHASE1.6.md)
77.3% checkpoint share came from an instrumented Phase 1.5 mixed workload before C4.
Reproduce the candidate medians from the repository root with

```sh
python3 - <<'PY'
import json, statistics
rows = list(map(json.loads, open('bench-results/phase1-closure/perf/gwp99-guard15.jsonl')))
for label in ('base', 'cand'):
    arm = [r for r in rows if r['label'] == label]
    assert len(arm) == 15
    for key in ('checkpoints_total','gc_segments_deleted_total','merge_output_bytes_total','store_obsolete_bytes','store_live_bytes'):
        x = [r['metrics']['nmm_'+key] for r in arm]
        print(label, key, statistics.median(x), max(x))
PY
d=$(mktemp -d)
rustc --edition 2024 -O bench/closure/merge_model.rs -o "$d/model"
"$d/model"
```

[Model](../bench/closure/merge_model.rs) using the actual [planner](../crates/nmm-core/src/maintenance.rs)
with default options, 64 MiB target, 6,000 synthetic 4 KiB segments, one synchronous
plan every N commits plus a final step. Each nonempty plan publishes once. Output size
equals summed input. Counts exclude framing, compression, maintenance timers, concurrent
appends, retries and GC. References count all entries serialized across manifests.

|N|Modelled merge bytes|Manifest references|Peak segments|
|---:|---:|---:|---:|
|16|69,664,768|117,284|35|
|32 (serve default interval in commits)|65,470,464|153,704|48|
|64|64,421,888|240,632|79|
|128|45,547,520|426,059|140|
|256|41,353,216|793,004|265|

At 128 versus 32 the model saves 19,922,944 rewrite bytes for 272,355 extra references.
Above **73.15 bytes per extra reference** the extra reference payload alone consumes
that saving. Measure actual encoded bytes, file counts and sync times before attempting
a cadence change. Replay 16/32/128 through multiple GC grace periods with pinned
readers and mixed sizes. Reject growing debt, slower reopen, freshness or tail regressions.
Keep lease, grace, adjacency, reservation and input bounds. No default change recommended.

For quality experiments in §4 follow the [LongMemEval authors](https://arxiv.org/abs/2410.10813)
in separating indexing, retrieval and reading. Freeze evidence labels and stratify temporal,
update and abstention cases so aggregate gains cannot hide regressions.

### Local verification

Darwin x86_64, Cargo 1.99.0, debug profile, 2fe4771. Ran the model above and
`cargo test --locked -p nmm-core --test store` (20 passed, including D1 fault isolation)
and `cargo test --locked -p nmm-core --lib -- maintenance:: chunker:: manifest::`
(10 passed). No Linux acceptance rerun, HTTP suite, full workspace or production change
in this follow-up. The earlier tie probe figures are inherited from session 11.
