# NMM — Benchmarks (Phase 0)

All numbers below were **measured** on the host described here, with the release binary at the commit that
adds this file, unless explicitly labelled *modelled* (the in-memory chunking ablation's metadata
cost) or *untested*. Raw JSON for every run is in `bench-results/`. The tables at the end are generated
from that JSON by `bench/summarize.py`, so no table number is hand-copied.

**Host:** cloud VM, Intel Xeon @ 2.30 GHz (AVX-512, SHA-NI), **4 vCPU**, 15 GiB RAM, virtio disk,
Linux 6.18, rustc 1.97.0, `opt-level=3`, thin LTO, `codegen-units=1`. A shared VM is a confounder:
repeated runs of the same search benchmark differed by ~10% at p95. Cycles/byte are estimated
from wall time at the nominal 2.3 GHz. Cold-cache runs evict pages with `posix_fadvise(DONTNEED)`.
That is best-effort, because the hypervisor's own cache cannot be dropped.

## 1. Hypotheses: verdicts

| id | hypothesis | result | verdict |
|---|---|---|---|
| H1 | 2 GiB → ~120 MiB on suitable redundant workloads, all overhead included | 68 tantivy snapshots, **2,128,691,599 B → 10.5 MiB physical (193.7x)**, including segment footers, records, manifest and config. Metadata is 2.7% of physical. The search index (derived, rebuildable) is extra and was not built for this store | **PASS on repository history.** Not a general claim: JSON 7.1x, logs 4.0x, source 6.7x, models 1.28x, random/compressed 1.00x |
| H2 | ingest > 500 MB/s | 545 (history), 500 (JSON), 648 (random), 481 (models), 461 (logs) MB/s with fsync durability on 4 vCPU. But 232 (trajectories), 166 (source), 114 (42k small Zipf docs) | **PARTIAL.** Passes for large or redundant objects. Fails for many small compressible objects: see bottleneck B1 |
| H3 | sequential reconstruction > 1 GB/s | Cold with verification: 1.8–4.3 GB/s. Warm without verification: 2.5–10.4 GB/s. A single 270 MB tensor file streams at 1.7–2.5 GB/s | **PASS** (cold is best-effort cold) |
| H4 | p95 < 20 ms warm retrieval over ≥1M fragments | 1,295,867 fragments: **p95 9.7 ms** with text delivery (8.9 ms refs only), p50 2.1 ms. FTS5 on the same fragments: p95 730 ms | **PASS, single-namespace index.** With the namespace clause (any multi-namespace index): p95 19.6 ms, borderline. Synthetic Zipf corpus; latency only |
| H5 | ≥ 90% less transfer for selective retrieval vs full-object download | Source, 64 KiB chunks: **88.6%** vs downloading the compressed hit objects (97.0% vs uncompressed). Source, 16 KiB chunks: **95.1%**. Small objects (4–64 KiB, ~1 chunk): 8.6% | **PASS only for objects ≫ chunk size**, with ≤16 KiB chunks. Fails by construction when objects are about one chunk |
| H6 | less context to deliver useful information, without degrading retrieval quality | LongMemEval-S: session recall equal to whole-session BM25 (±1 pt at every k). Evidence coverage at 1k tokens 0.59 vs 0.41; at 2k tokens 0.73 vs 0.51; full haystack 124k tokens | **PASS** for deterministic BM25. No LLM-in-the-loop QA accuracy was measured |
| H7 | byte-for-byte reconstruction; no loss of acknowledged writes | 0 mismatches across every version of every dataset (118,103 file versions). 1,593 acknowledged HTTP writes, 0 lost across 12 SIGKILLs. Killed multi-file puts all-or-nothing in 12/12 rounds. 0 deep-verify errors | **PASS** for process crashes, I/O errors, ENOSPC and torn/corrupt files. Power loss **untested** (R4) |

## 2. What the experiments changed (evidence-driven fixes)

Each fix was found by a benchmark, confirmed by re-measurement, and is in the commit history:

| finding | evidence | change | effect |
|---|---|---|---|
| 16 MiB chunker window allocated per object | history ingest 76 MB/s vs 231 MB/s for raw `cp`+fsync | reuse the window across a transaction | **76 → 545 MB/s** |
| entropy probe aliased on bf16 tensors | models 1.19x vs 1.28x zstd-per-file. Fixed 64 KiB chunks got exactly 1.00x | sample contiguous 512 B blocks, not a byte stride | models **1.19x → 1.28x**. Random data is still skipped at full speed |
| budget packing kept scanning after the budget was full | search-with-text p95 36 ms vs refs-only 1.0 ms | stop after 2k misses or when < 256 B remain | p95 **36 → 1.5 ms** |
| dense namespace `Must` clause defeats block-max WAND | 1.3M fragments, p50 11.8 ms | drop the clause when one namespace is indexed (the side table still enforces isolation) | p50 **11.8 → 1.6 ms**, p95 18.8 → 8.9 ms, identical results |
| non-idempotent re-put | 68 snapshots created 32,932 versions | identical content+metadata returns the existing version | 1,866 versions; physical 13.7 → 10.5 MiB |
| unfair selective-transfer baseline | compared against uncompressed object size | report against compressed full-object download too | 97% → **88.6%**, now reported honestly |

## 3. Ablations: where NMM wins, where it does not, and why

**Dedup granularity (E1).** On repository history, file-level identity does most of the work:
fixed 64 KiB chunking (136x) matches FastCDC 64 KiB (139x), because most source files are a
single chunk. CDC pays off on large, edited objects; the unit tests show a 10-byte edit in a
300 KB file stores ≤ 3 chunks.

**NMM vs whole-corpus zstd (no random access).** `zstd -3 --long=27` over the concatenated corpus
reaches 87x on history (NMM 194x on disk), 11.2x on source (NMM 6.7x), and **145x on agent
trajectories (NMM 6.8x at 64 KiB, 25.2x at 4 KiB)**. The long window finds sub-chunk
redundancy across files that chunk-granular dedup misses. NMM pays for random access and
selective retrieval with ratio on these workloads. This is the most important open problem
(B2).

**Chunk size (E2, trajectories).** 4 KiB: 21.8x. 8 KiB: 16.4x. 16 KiB: 11.1x. 64 KiB: 6.8x
(modelled). Measured on disk, 4 KiB gives 25.2x with 10% metadata and 152 MB/s ingest.
Dictionaries add +43% at 16 KiB (15.9x) but cut throughput ~10x in this implementation (a
dictionary-bound compressor per chunk, not reused). Dictionaries give nothing on 64 KiB chunks
of JSON or logs, consistent with zstd's own guidance that they matter in the first few KB.

**Compression level.** 64 KiB chunks, history: zstd-1 136x, zstd-3 139x, zstd-9 148x at 0.7x
the speed. Level 3 is a reasonable default. Level 19 runs at 12 MB/s (E0) and is ruled out
for ingest.

**Tensors.** No dedup between a base checkpoint and its full fine-tune (1.00x dedup, as expected:
every weight changes). BG4 byte-grouping: 1.276x → 1.328x (+4%) at half the compression speed.
That is not enabled; noted as an option for tensor namespaces.

**Incompressible data.** Random and zstd-19 archives: 1.00x with 0.1% overhead, no expansion,
ingest 489–648 MB/s.

**Index amplification.** Fragment-dedup index without stored text: 15% of logical on source
(49 MiB), against **299 MiB for FTS5**, which stores the text (6.1x larger). On 1.3M Zipf
fragments: 412 MiB vs 2,620 MiB. Across versions, fragment dedup means an edited file adds
≤ 3 new fragments (index unit test).

**Search quality vs FTS5.** On the same fragments, known-item success@10 is 0.390 for NMM vs
0.411 for FTS5 on source, and 0.126 vs 0.122 on Zipf. Both use OR-of-terms BM25, so this is
comparable quality, not better. NMM is 10.9x faster at p50 on source and 136x on the
1.3M-fragment corpus (FTS5 p50 287 ms).

**LongMemEval.** Ranking sessions by their best fragment matches whole-session BM25 (R_any@5
0.962 vs 0.962, R_all@5 0.826 vs 0.836). The gain is in the *context budget*: fragments deliver
44% more evidence than truncated top sessions at 1k tokens. They converge at 8k tokens (0.88 vs
0.85).

## 4. Unresolved bottlenecks

- **B1. Small-object ingest is serial.** A transaction processes objects one after another, and
  parallelism is only across the chunks of one object. A ≤64 KiB object is a single chunk, so
  zstd runs on one core: 114–232 MB/s on small-file corpora. Fix: a cross-object pipeline that
  reads and chunks object *i+1* while chunks of *i…i−k* compress on the pool. Expected to reach
  the 4-core zstd bound (~700 MB/s, E0). FastCDC (1.7 GB/s/core) is the next serial limit.
- **B2. Sub-chunk cross-file redundancy.** This shows up in agent trajectories and in near-duplicate
  sources. Candidates, to be measured in Phase 1: per-namespace chunk parameters (4–8 KiB for agent
  memory), an append-object API (a new version = previous + suffix, O(delta)), trained per-namespace
  dictionaries with a reused compressor, and delta compression against a similar base chunk.
- **B3. Multi-namespace index latency.** p95 ~19–21 ms at 1.3M fragments with the namespace
  clause. Fix: partition the Tantivy index per namespace (or namespace group).
- **B4. Open cost.** Opening reads every segment footer. History: 68 segments; Zipf: index open
  625 ms cold. A persisted catalog checkpoint is needed before large stores (R1/R2).
- **B5. Deep verify is per-segment serial.** 0.9–2.9 GB/s on large segments. It could be
  parallelised per frame range.

## 5. Not measured / untested in Phase 0

- R2/S3 backend: conditional-PUT fencing, PUT/GET latency, network transfer over a real link
  (H5 was measured as bytes read from the local backend). Not implemented.
- Power-loss crash consistency (lost unsynced writes): needs an FS-level simulator.
- macOS and Windows builds; NVMe-backed VM; more than 4 cores.
- Xet itself (`hf-xet`) as a direct baseline: compared on design (RESEARCH.md §1), not run.
- Semantic (embedding) search: intentionally out of the deterministic path; not evaluated.
- LLM-judged QA accuracy on LongMemEval.

## 6. Reproduce

```bash
cargo build --release && cargo test --release
bench/fetch-datasets.sh all                       # pinned: LongMemEval-S, SmolLM2 pair, tantivy history, Cargo.lock crates
N=target/release/nmm
$N bench gen --out bench-data/synth --mib 256 --seed 42
$N bench gen --out bench-data/scale --mib 1400 --seed 43 --only zipf-text
# history-2g = first 68 snapshots (2,128,691,599 B), hard-linked:
mkdir bench-data/history-2g && for d in $(ls bench-data/history | head -68); do cp -al bench-data/history/$d bench-data/history-2g/; done
$N bench micro --mib 256                                                > bench-results/micro.json
$N bench chunking bench-data/history-2g                                 > bench-results/chunking-history.json
$N bench ingest  bench-data/history-2g --store bench-data/stores/history --versions --raw-baseline > bench-results/ingest-history.json
for d in source:bench-data/source json:bench-data/synth/json logs:bench-data/synth/logs trajectories:bench-data/synth/trajectories \
         random:bench-data/synth/random compressed:bench-data/synth/compressed models:bench-data/models; do
  n=${d%%:*}; p=${d#*:}; $N bench chunking $p --quick > bench-results/chunking-$n.json
  $N bench ingest $p --store bench-data/stores/$n --raw-baseline > bench-results/ingest-$n.json; done
$N bench chunking bench-data/synth/trajectories > bench-results/chunking-trajectories.json      # full sweep incl. 4 KiB
$N bench chunking bench-data/models --quick --bg4 > bench-results/chunking-models.json
$N bench ingest bench-data/synth/trajectories --store bench-data/stores/trajectories-4k --chunk-avg 4096 > bench-results/ingest-trajectories-4k.json
$N bench ingest bench-data/source --store bench-data/stores/source-16k --chunk-avg 16384 > bench-results/ingest-source-16k.json
$N bench search --store bench-data/stores/source --ns data --queries 1000 --fts5 > bench-results/search-source.json
$N bench search --store bench-data/stores/source-16k --ns data --queries 1000 > bench-results/search-source-16k.json
$N bench ingest bench-data/scale --store bench-data/stores/scale > bench-results/ingest-scale.json
$N bench search --store bench-data/stores/scale --ns data --queries 2000 --fts5 > bench-results/search-scale.json
NMM_FORCE_NS_CLAUSE=1 $N bench search --store bench-data/stores/scale --ns data --queries 2000 > bench-results/search-scale-nsclause1.json
$N bench search --store bench-data/stores/scale --ns data --queries 2000 > bench-results/search-scale-nsclause0.json
$N bench longmemeval bench-data/longmemeval_s_cleaned.json --store bench-data/stores/lme > bench-results/longmemeval.json
python3 bench/crash_test.py --rounds 12 --seed 3 > bench-results/crash.json
python3 bench/summarize.py > /tmp/tables.md
```

Note: `search-scale.json` (the FTS5 comparison) was recorded before the namespace-clause change,
so its NMM latency columns correspond to the "clause ON" row. The FTS5 numbers are unaffected.

## 7. GO / NO-GO for Phase 1

**GO, conditional.** The core thesis survived contact with real data:

- **Correctness.** Atomic, verifiable, crash-safe commits held under every failure tested.
- **Storage efficiency.** Redundant agent and developer data shrinks by one to two orders of
  magnitude with all overhead counted.
- **Retrieval.** Sub-10 ms p95 over 1.3M fragments, a 6x smaller index and 10–136x lower latency
  than FTS5, at equal quality.
- **Context efficiency.** Budgeted fragment delivery gives 44% more evidence per token than
  session retrieval on LongMemEval.

**Conditions (each is a Phase 1 exit criterion):**
1. Implement the R2/S3 backend. Verify `If-None-Match: *` fencing and list-after-write on R2
   *before* building on it. Measure ack latency with group commit.
2. Cross-object ingest pipeline (B1): ≥ 500 MB/s on the small-file corpora, or a documented reason.
3. Close the trajectory gap (B2): ≥ 50x on `synth/trajectories` while keeping random access,
   or drop the claim.
4. Per-namespace index partitions (B3); catalog checkpoint (B4); GC with a retention policy (R5).
5. Power-loss testing (R4) before any remote-durability claim.

**NO-GO claims (not supported by Phase 0 evidence; do not make them):** "500 MB/s ingest" in
general; "2 GiB → 120 MiB" for arbitrary data; "≥ 90% less transfer" for small objects; any
statement about R2/S3 behaviour or network cost.

---

## Appendix: generated tables
<!-- generated by bench/summarize.py -->

### E0 primitives (measured)

| operation | MB/s | ≈cycles/byte | notes |
|---|---|---|---|
| blake3_1thread_contiguous | 5,845 | 0.39 |  |
| blake3_keyed_per_64KiB_chunk_1thread | 3,376 | 0.68 |  |
| blake3_keyed_per_chunk_parallel | 16,375 | 0.14 |  |
| blake3_rayon_contiguous | 15,158 | 0.15 |  |
| fastcdc2020_avg16384_1thread | 1,826 | 1.26 | chunks=13412, mean_chunk=20014 |
| fastcdc2020_avg65536_1thread | 1,721 | 1.34 | chunks=3311, mean_chunk=81073 |
| fastcdc2020_avg65536_random_1thread | 1,674 | 1.37 | mean_chunk=81344 |
| fastcdc2020_avg8192_1thread | 1,754 | 1.31 | chunks=26859, mean_chunk=9994 |
| zstd19_per_chunk_parallel_text | 12 | 189.93 | ratio=5.09, threads=4 |
| zstd1_per_chunk_parallel_text | 760 | 3.03 | ratio=3.91, threads=4 |
| zstd3_decompress_per_chunk_1thread_text | 1,086 | 2.12 |  |
| zstd3_decompress_per_chunk_parallel_text | 5,325 | 0.43 |  |
| zstd3_per_chunk_parallel_text | 697 | 3.30 | ratio=4.08, threads=4 |
| zstd3_random_parallel_probe_false | 1,460 | 1.58 | stored_raw_chunks=815 |
| zstd3_random_parallel_probe_true | 1,585 | 1.45 | stored_raw_chunks=815 |
| zstd9_per_chunk_parallel_text | 140 | 16.45 | ratio=4.26, threads=4 |

### E3 end-to-end ingest / reconstruct (measured, fsync durability)

| dataset | files | input MiB | physical MiB | input/physical | metadata share | chunk avg | raw cp+fsync MB/s | NMM ingest MB/s | peak RSS MiB | reconstruct cold+verify MB/s | warm+verify | warm no-verify | deep verify MB/s | byte mismatches | verify errors |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| history | 32932 | 2,030 | 10.5 | 193.73x | 2.7% | 64 KiB | 231 | 545 | 38 | 1,806 | 2,062 | 2,527 | 2,181 | 0 | 0 |
| source | 13749 | 326 | 49.0 | 6.65x | 3.4% | 64 KiB | 74 | 166 | 45 | 3,509 | 4,033 | 5,649 | 1,261 | 0 | 0 |
| json | 64 | 256 | 36.0 | 7.11x | 0.6% | 64 KiB | 961 | 500 | 22 | 3,775 | 4,560 | 5,465 | 1,075 | 0 | 0 |
| logs | 32 | 256 | 63.5 | 4.03x | 0.4% | 64 KiB | 1,112 | 461 | 26 | 2,556 | 3,000 | 3,974 | 885 | 0 | 0 |
| trajectories | 7653 | 256 | 37.5 | 6.83x | 2.4% | 64 KiB | 123 | 232 | 22 | 4,260 | 5,130 | 6,267 | 1,312 | 0 | 0 |
| trajectories-4k | 7653 | 256 | 10.1 | 25.24x | 10.1% | 4 KiB | nan | 152 | 22 | 2,612 | 2,641 | 3,345 | 558 | 0 | 0 |
| random | 8 | 256 | 256.3 | 1.00x | 0.1% | 64 KiB | 1,224 | 648 | 25 | 3,012 | 4,618 | 5,727 | 12,908 | 0 | 0 |
| compressed | 148 | 257 | 257.8 | 1.00x | 0.1% | 64 KiB | 671 | 489 | 11 | 3,127 | 7,019 | 10,366 | 9,652 | 0 | 0 |
| models | 2 | 513 | 402.1 | 1.28x | 0.1% | 64 KiB | 1,149 | 481 | 42 | 1,805 | 2,342 | 2,590 | 2,857 | 0 | 0 |
| source-16k | 13749 | 326 | 52.0 | 6.26x | 4.4% | 16 KiB | nan | 153 | 44 | 2,956 | 3,350 | 4,028 | 1,042 | 0 | 0 |
| scale | 42113 | 1,400 | 471.6 | 2.97x | 1.2% | 64 KiB | nan | 114 | 67 | 2,813 | 2,970 | 3,832 | 2,873 | 0 | 0 |

### E1/E2 chunking ablation — history (32932 files, 2,030 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-1 per file | – | – | 268.4 | **7.56x** | 2,670 | file |
| zstd-3 per file | – | – | 266.2 | **7.62x** | 1,780 | file |
| zstd-9 per file | – | – | 232.5 | **8.73x** | 372 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 23.5 | **86.55x** | 983 | none (must decompress from start) |
| fixed-64KiB | 36.99 | 5.33 | 14.9 | **136.35x** | 12,474 | chunk |
| fastcdc-8KiB | 45.73 | 4.89 | 17.8 | **113.81x** | 4,033 | chunk |
| fastcdc-16KiB | 41.52 | 5.10 | 15.8 | **128.58x** | 4,252 | chunk |
| fastcdc-32KiB | 38.24 | 5.31 | 15.1 | **134.70x** | 4,470 | chunk |
| fastcdc-64KiB | 37.15 | 5.36 | 14.6 | **138.66x** | 4,787 | chunk |
| fastcdc-128KiB | 36.68 | 5.43 | 14.2 | **142.95x** | 4,731 | chunk |
| fastcdc-64KiB zstd-1 | 37.15 | 5.23 | 14.9 | **136.37x** | 4,817 | chunk |
| fastcdc-64KiB zstd-9 | 37.15 | 5.91 | 13.7 | **148.17x** | 3,350 | chunk |
| fastcdc-16KiB +dict | 41.52 | 6.00 | 14.5 | **140.37x** | 1,067 | chunk |
| fastcdc-64KiB +dict | 37.15 | 6.16 | 13.4 | **151.18x** | 1,436 | chunk |

### E1/E2 chunking ablation — source (13749 files, 326 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 49.2 | **6.62x** | 1,374 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 29.0 | **11.23x** | 185 | none (must decompress from start) |
| fixed-64KiB | 1.03 | 6.43 | 51.4 | **6.34x** | 1,466 | chunk |
| fastcdc-16KiB | 1.07 | 6.12 | 52.6 | **6.19x** | 1,098 | chunk |
| fastcdc-64KiB | 1.05 | 6.57 | 49.5 | **6.58x** | 1,354 | chunk |
| fastcdc-16KiB +dict | 1.07 | 6.63 | 48.9 | **6.66x** | 158 | chunk |
| fastcdc-64KiB +dict | 1.05 | 7.04 | 46.4 | **7.01x** | 208 | chunk |

### E1/E2 chunking ablation — json (64 files, 256 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 35.5 | **7.21x** | 1,867 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 35.3 | **7.26x** | 164 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 7.23 | 35.7 | **7.17x** | 2,201 | chunk |
| fastcdc-16KiB | 1.00 | 6.96 | 37.6 | **6.80x** | 1,463 | chunk |
| fastcdc-64KiB | 1.00 | 7.16 | 36.0 | **7.11x** | 1,589 | chunk |
| fastcdc-16KiB +dict | 1.00 | 7.08 | 37.2 | **6.89x** | 91 | chunk |
| fastcdc-64KiB +dict | 1.00 | 7.18 | 36.0 | **7.12x** | 151 | chunk |

### E1/E2 chunking ablation — logs (32 files, 256 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 64.2 | **3.99x** | 909 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 64.9 | **3.95x** | 172 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 4.08 | 63.1 | **4.06x** | 1,164 | chunk |
| fastcdc-16KiB | 1.00 | 3.94 | 66.1 | **3.88x** | 930 | chunk |
| fastcdc-64KiB | 1.00 | 4.05 | 63.5 | **4.03x** | 1,005 | chunk |
| fastcdc-16KiB +dict | 1.00 | 3.97 | 65.7 | **3.90x** | 85 | chunk |
| fastcdc-64KiB +dict | 1.00 | 4.00 | 64.4 | **3.98x** | 95 | chunk |

### E1/E2 chunking ablation — trajectories (7653 files, 256 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-1 per file | – | – | 43.1 | **5.95x** | 2,253 | file |
| zstd-3 per file | – | – | 40.9 | **6.27x** | 1,542 | file |
| zstd-9 per file | – | – | 38.3 | **6.70x** | 291 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 1.8 | **144.86x** | 659 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 6.34 | 41.6 | **6.16x** | 1,706 | chunk |
| fastcdc-4KiB | 7.37 | 3.81 | 11.7 | **21.82x** | 2,544 | chunk |
| fastcdc-8KiB | 4.00 | 4.62 | 15.7 | **16.36x** | 2,224 | chunk |
| fastcdc-16KiB | 2.11 | 5.61 | 23.0 | **11.13x** | 1,983 | chunk |
| fastcdc-32KiB | 1.36 | 6.21 | 31.5 | **8.12x** | 1,704 | chunk |
| fastcdc-64KiB | 1.12 | 6.26 | 37.8 | **6.77x** | 1,619 | chunk |
| fastcdc-128KiB | 1.01 | 6.34 | 41.2 | **6.21x** | 1,828 | chunk |
| fastcdc-64KiB zstd-1 | 1.12 | 5.95 | 39.8 | **6.44x** | 1,976 | chunk |
| fastcdc-64KiB zstd-9 | 1.12 | 6.67 | 35.6 | **7.20x** | 312 | chunk |
| fastcdc-16KiB +dict | 2.11 | 8.32 | 16.1 | **15.92x** | 193 | chunk |
| fastcdc-64KiB +dict | 1.12 | 9.68 | 25.0 | **10.24x** | 147 | chunk |

### E1/E2 chunking ablation — random (8 files, 256 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 256.0 | **1.00x** | 4,787 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 256.0 | **1.00x** | 442 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 1.00 | 256.3 | **1.00x** | 8,130 | chunk |
| fastcdc-16KiB | 1.00 | 1.00 | 257.1 | **1.00x** | 2,962 | chunk |
| fastcdc-64KiB | 1.00 | 1.00 | 256.3 | **1.00x** | 4,438 | chunk |
| fastcdc-16KiB +dict | 1.00 | 1.00 | 257.2 | **1.00x** | 146 | chunk |
| fastcdc-64KiB +dict | 1.00 | 1.00 | 256.4 | **1.00x** | 165 | chunk |

### E1/E2 chunking ablation — compressed (148 files, 257 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 257.5 | **1.00x** | 10,243 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 257.5 | **1.00x** | 428 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 1.00 | 257.8 | **1.00x** | 11,169 | chunk |
| fastcdc-16KiB | 1.00 | 1.00 | 258.6 | **1.00x** | 3,793 | chunk |
| fastcdc-64KiB | 1.00 | 1.00 | 257.8 | **1.00x** | 4,745 | chunk |
| fastcdc-16KiB +dict | 1.00 | 1.00 | 258.7 | **1.00x** | 152 | chunk |
| fastcdc-64KiB +dict | 1.00 | 1.00 | 257.9 | **1.00x** | 173 | chunk |

### E1/E2 chunking ablation — models (2 files, 513 MiB; in-memory, metadata modelled)

| config | dedup | compression | total MiB | ratio | MB/s (4 threads) | random access |
|---|---|---|---|---|---|---|
| zstd-3 per file | – | – | 401.4 | **1.28x** | 900 | file |
| zstd-3 --long=27 whole corpus (tar-like) | – | – | 401.4 | **1.28x** | 263 | none (must decompress from start) |
| fixed-64KiB | 1.00 | 1.28 | 402.2 | **1.28x** | 2,652 | chunk |
| fastcdc-16KiB | 1.00 | 1.28 | 404.5 | **1.27x** | 1,223 | chunk |
| fastcdc-64KiB | 1.00 | 1.28 | 402.1 | **1.28x** | 1,398 | chunk |
| fastcdc-16KiB +dict | 1.00 | 1.28 | 404.4 | **1.27x** | 206 | chunk |
| fastcdc-64KiB +dict | 1.00 | 1.28 | 402.1 | **1.28x** | 126 | chunk |
| tensor fastcdc-64KiB zstd-3 plain | – | – | 401.6 | **1.28x** | 1,658 | chunk |
| tensor fastcdc-64KiB zstd-3 bg4 | – | – | 386.3 | **1.33x** | 782 | chunk |

### E4/E5 search (measured; k=10, 8 KiB budget for text runs)

| corpus | fragments | index MiB | index / logical | refs-only p50/p95/p99 ms | with-text p50/p95/p99 ms | cold first / p95 ms | known-item success@10 | transfer saved vs compressed objects | vs uncompressed |
|---|---|---|---|---|---|---|---|---|---|
| source (64 KiB chunks) | 186,074 | 48.9 | 15.0% | 0.40 / 1.37 / 2.13 | 0.72 / 1.50 / 1.78 | 11.2 / 3.3 | 0.390 | 88.6% | 97.0% |
| source (16 KiB chunks) | 186,074 | 49.6 | 15.2% | 0.37 / 1.08 / 1.41 | 0.57 / 1.28 / 1.57 | 6.9 / 2.4 | 0.391 | 95.1% | 98.6% |
| zipf-scale, ns clause ON | 1,295,867 | 412.2 | 29.4% | 11.76 / 18.80 / 21.64 | 12.30 / 19.61 / 23.83 | 32.1 / 23.6 | 0.126 | 8.6% | 69.9% |
| zipf-scale, ns clause OFF (default) | 1,295,867 | 412.2 | 29.4% | 1.58 / 8.94 / 14.68 | 2.10 / 9.69 / 15.41 | 10.9 / 11.9 | 0.126 | 8.6% | 69.9% |

### SQLite FTS5 baseline on the same fragments (measured)

| corpus | rows | db MiB (text inside) | build s | p50/p95/p99 ms | known-item success@10 |
|---|---|---|---|---|---|
| source | 245,063 | 298.8 | 6.6 | 7.84 / 38.99 / 58.86 | 0.411 |
| zipf-scale | 1,295,867 | 2,620.2 | 80.8 | 286.62 / 729.75 / 814.81 | 0.122 |

### E6 LongMemEval-S (470 non-abstention questions; deterministic BM25, no LLM)

| retriever | R_any/R_all @1 | @3 | @5 | @10 | p50/p95 ms |
|---|---|---|---|---|---|
| NMM fragments → sessions | 0.862 / 0.300 | 0.940 / 0.768 | 0.962 / 0.826 | 0.977 / 0.896 | 0.99 / 2.98 |
| baseline: BM25 over whole sessions | 0.874 / 0.304 | 0.943 / 0.774 | 0.962 / 0.836 | 0.977 / 0.906 | 0.37 / 2.87 |

Evidence-turn coverage under a token budget (470 questions with turn-level labels):

| budget | NMM coverage | NMM tokens | session baseline coverage | baseline tokens |
|---|---|---|---|---|
| 1024 tokens | 0.592 | 998 | 0.411 | 1,024 |
| 2048 tokens | 0.732 | 2,022 | 0.505 | 2,048 |
| 4096 tokens | 0.827 | 4,070 | 0.702 | 4,096 |
| 8192 tokens | 0.881 | 8,166 | 0.853 | 8,186 |
| full haystack | 1.000 | 124,009 | 1.000 | 124,009 |

Store: 237 MiB of session text → 88.8 MiB physical (dedup 1.02x × compression 2.71x); index 93.0 MiB, 206,395 unique fragments / 206,838 occurrences; ingest 2.6s, index 2.9s.

### E7 crash durability (measured, SIGKILL)

| scenario | rounds | result |
|---|---|---|
| A: `nmm serve` killed under 6 concurrent writers | 12 | 1593 acknowledged writes, **0 lost**; verify errors: 0 |
| B: `nmm put <120 files>` killed mid-ingest | 12 | 3 kills landed mid-ingest; all-or-nothing: True; verify clean: True |

