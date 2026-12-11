# NMM — Experiments (Phase 0)

Hypotheses were fixed **before** measurement (from the Phase 0 brief). They are hypotheses, not
guarantees. A result counts only if it includes all overhead (metadata, indexes, manifests) and
was produced with durability on.

## Hypotheses

| id | hypothesis | pass criterion |
| --- | --- | --- |
| H1 | Redundant workloads: 2 GiB → ~120 MiB on disk, all overhead included | `physical_bytes` ≤ 120 MiB for a ≈2 GiB repository-history corpus (ratio ≥ 17.1x) |
| H2 | Local ingestion > 500 MB/s | `bench ingest` MB/s (logical) > 500 with fsync durability |
| H3 | Sequential reconstruction > 1 GB/s | `bench ingest` reconstruct MB/s > 1000 (warm, verification on); cold reported separately |
| H4 | Sub-20 ms p95 warm retrieval over ≥1M indexed fragments | `bench search` warm p95 < 20 ms with ≥ 1,000,000 fragments |
| H5 | ≥90% less transfer for selective retrieval vs full-object download | `1 − store_bytes_read / full_hit_objects_bytes` ≥ 0.90 |
| H6 | Less context to deliver useful information, without degrading retrieval quality | LongMemEval: NMM fragment retrieval recall ≥ session-BM25 baseline; evidence coverage at small budgets ≥ baseline |
| H7 | Byte-for-byte reconstruction; no loss of acknowledged writes | 0 mismatches in every `bench ingest`; 0 lost acks in `crash_test.py`; 0 verify errors |

## Experiments

| id | name | command | measures |
| --- | --- | --- | --- |
| E0 | primitives | `nmm bench micro --mib 256` | MB/s and estimated cycles/byte of BLAKE3, FastCDC, zstd 1/3/9/19 (per-chunk, parallel), decode, entropy probe |
| E1/E2 | chunking × dedup × compression ablation | `nmm bench chunking <dir>` | ratio and throughput: zstd per file (1/3/9), zstd whole-corpus `--long=27`, fixed 64 KiB, FastCDC 8–128 KiB, zstd 1/3/9, trained dictionaries; BG4 for tensors |
| E3 | end-to-end ingest/reconstruct | `nmm bench ingest <dir> --store <new> [--versions] --raw-baseline` | ingest MB/s (fsync), commit latency, peak RSS, physical bytes, overhead, deep-verify MB/s, reconstruct MB/s (cold/warm, verify on/off), byte-for-byte check of every version |
| E4/E5 | search | `nmm bench search --store <s> --ns <ns> --queries 1000 --fts5` | warm and cold latency (p50/p95/p99), known-item success@k, delivered bytes, store bytes read vs full-object bytes, index size/amplification, SQLite FTS5 baseline |
| E6 | agent-memory retrieval quality | `nmm bench longmemeval bench-data/longmemeval_s_cleaned.json --store <new>` | session recall_any/all@{1,3,5,10} vs session-granularity BM25; evidence coverage and tokens delivered at 1k/2k/4k/8k-token budgets |
| E7 | crash durability | `bench/crash_test.py --rounds 12` | lost acknowledged writes after SIGKILL of the server under concurrent load; atomicity of a killed multi-file `put` |
| E8 | fault injection | `cargo test --release` | sliding failure of every mutating I/O of a commit; ENOSPC; torn manifests; random bit flips in segments; parser fuzz properties |

## Datasets (pinned; `bench/fetch-datasets.sh`, `nmm bench gen`)

| dataset | source | revision | notes |
| --- | --- | --- | --- |
| repo history | github.com/quickwit-oss/tantivy, 129 evenly spaced first-parent snapshots between tags 0.22.0 (`17d5869a`) and 0.27.0 (`a22c1b18`) | pinned commits | `history-2g` = first 68 snapshots = 2,128,691,599 B (H1 corpus) |
| source code | every crate in this workspace's `Cargo.lock` | lockfile | real Rust/C source, docs, tests |
| model checkpoints | HuggingFaceTB/SmolLM2-135M (`93efa2f0`) and -Instruct (`12fd25f7`) `model.safetensors` | pinned HF revisions | bf16 tensors; a base/fine-tune pair |
| LongMemEval-S | xiaowu0162/longmemeval-cleaned `longmemeval_s_cleaned.json` | `98d7416c` | 500 questions, ~115k tokens of haystack each |
| json / logs / trajectories / random / compressed / zipf-text | `nmm bench gen --seed 42 --mib 256` | seed 42 | **synthetic**. Trajectories persist the full history at every step (a common framework behaviour). zipf-text is used only for latency at scale, never for quality claims |

## Method

- Release build (`opt-level=3`, thin LTO, `codegen-units=1`), the same binary for every run.
- Durability: identical for every NMM run (fsync segments, rename, fsync dir; manifest via link + fsync).
  The raw-copy baseline also fsyncs every file.
- Deterministic seeds for generated data and query sampling (`--seed`).
- Cold cache: `posix_fadvise(POSIX_FADV_DONTNEED)` on every segment/index file (no root needed).
  It is best-effort: the hypervisor's host cache is outside our control.
- Raw JSON results are saved under `bench-results/` and summarised in BENCHMARKS.md, which marks
  each number as **measured**, **modelled** or **untested**.
- Known confounders: a shared 4-vCPU cloud VM (noisy neighbours, unknown disk QoS). Throughput is
  bounded by 4 cores. Cycles/byte are *estimated* from wall time at the nominal 2.3 GHz.

## Phase 1.1 Additions (see `PHASE1.1.md` and `bench-results/p1.1/`)

- **Immutable baseline & 5-rep distributions (`bench/reproduce_baseline_p11.py`):** Compares `/tmp/nmm-p1-baseline` (`61e7abe`) head-to-head against Phase 1.1 on the exact same 2-vCPU Xeon host (`N=5` repetitions; mean, median, SD, min/max).
- **Competitive storage suite (`bench/competitive_storage_p11.py`):** Evaluates NMM vs Git packed history (`git gc` / `--aggressive`), Restic `0.16.4`, BorgBackup `1.2.8` (`zstd-3`/`zstd-9`), and `tar + zstd-3 --long=27` on identical real corpora (`history` 2.06 GB, `trajectories` 871.7 MB, `source` 448.6 MB).
- **Real agent trajectory corpora (`bench-results/p1.1/datasets.json`):** Primary `nebius/SWE-agent-trajectories` shards 00000–00001 (`871.7 MB`, 13,340 files) + extra shards 00002–00004 (`1.3 GiB`, 20,010 files) + independent held-out `SWE-bench/SWE-smith-trajectories` shard 0000 (`369.8 MB`, 3,013 files). Zero synthetic duplication.
- **Trajectory compression & incremental checkpoints (`bench/traj_research_p11.py`, `bench/traj_incremental_p11.py`):** 9 lossless strategies across primary + held-out corpora, plus 80 real trajectories replayed as 16 incremental prefix checkpoints.
- **Extreme multi-namespace retrieval & concurrency (`nmm bench search --fts5 --standalone-tantivy --concurrency 1,8,32,64,128`):** 1,833,589 real fragment occurrences (1,129,792 unique) across 4 namespaces, comparing Phase 1 monolithic vs Phase 1.1 partitioned index, default + external-content SQLite FTS5, and standalone Tantivy.
- **LongMemEval stronger baseline & citation check (`nmm bench longmemeval`):** Adds standalone fragment-level BM25 baseline and automated byte-exact citation verification across all fetched hits.
- **Simulated power-loss testing (`crates/nmm-core/tests/power_loss.rs`):** CrashMonkey/ACE-inspired `PowerLossBackend` replaying every sync barrier, torn write, and reordered manifest.

## Phase 1.2 Additions (see `PHASE1.2.md` and `bench-results/p1.2/`)

Acceptance criteria were written before each measurement; thresholds were tuned on tuning data
only (query seed 1; compression on `trajectories`) and judged on held-out data (query seed 2;
`trajs_extra`, `swesmith_trajs`).

| id | hypothesis | frozen acceptance | result |
| --- | --- | --- | --- |
| retrieval gate | fetch/resolve/read-path optimizations keep results | 0 differing hit lists (keys, versions, offsets, scores, text hash, refs) on tuning and held-out sets | 0 of 130,000 held-out lists differ — accepted |
| k + slack | smaller initial top-k is faster without changing results | identical hit lists | 4/4000 differ — rejected |
| H-B1 | trained dictionaries approach grouped frames | dict ratio ≥ 0.8 × grouped-4 MiB on both held-out corpora | 0.45 / 0.90 — rejected |
| H-A1 | prefetching the next ingest window cuts wall ≥ 10 % | ≥ 10 % beyond variance, bounded RSS | 0.935× / 1.00× — rejected |
| H-B2 | cross-directory grouping improves small-directory ratio | ≥ 1.3× swesmith, ≤ 1 % loss on trajs, random-read p95 ≤ +20 % | 1.42× but p95 +180 % — rejected |
| H-C1 | parallel partition search cuts cross-namespace latency | identical hits, p95 gain beyond variance | 24.6 → 10.7 ms — accepted |

Method additions:

- Baseline = `0632def` + A6 arena fix, built on the same host; ≥ 5 repetitions with alternating
  A/B order for principal claims; a gain is claimed only when min–max ranges do not overlap.
- HTTP end-to-end harness (`bench/p12/http_search.py`, `reps.sh`, `summarize_reps.py`,
  `compare_hits.py`) with per-query hit dumps; queries generated from raw corpus files.
- Cold vs warm input is labelled per result (`bench ingest` drops the input cache; `nmm put`
  measurements are warm).
- Datasets pinned to revisions with recorded licenses and a defined manifest hash
  (`bench/p12/fetch_p12.sh`, `dataset_manifest.py`, `extract_swesmith.py`, `extract_swezero.py`,
  `bench-results/p1.2/datasets.json`). Only real execution traces and source are used for scale and
  quality; synthetic data only in correctness tests.
- Capability-equivalent known-item metric (`known_item_success_at_k_occurrence`).
