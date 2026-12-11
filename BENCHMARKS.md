# NMM — Phase 1.1 Reproducible Benchmarks (`BENCHMARKS.md`)

> **Auto-generated** from raw JSON artifacts in `bench-results/p1.1/` by `python3 bench/report_p11.py`.

## 1. Environment, Provenance & Binary Audit

- **Commit SHA:** `4844e597d714a33af4834e538e023bf173917d7f`
- **Binary SHA-256 (`target/release/nmm`):** `3a894f493b10956cf8eb5e8de5288bed12213b46ec7c13ece5dd3248ee7ffe68`
- **Baseline Binary SHA-256 (`/tmp/nmm-p1-baseline` from `61e7abe`):** `30c45cde89d7459bb31bebd010b52db5b9ad272255aa7f389f3785ae8933028c`
- **Compiler:** `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- **Host:** `Intel(R) Xeon(R) CPU @ 2.30GHz` (2 vCPU), `MemTotal:        8149968 kB`, Linux `6.18.65` (`x86_64`)
- **Binary Size:** 11.13 MB stripped (86.98 MB with debuginfo); dynamic deps: `libc`, `libm`, `libgcc_s` only
- **Dependencies:** 20 direct external crates (247 transitive)
- **CLI Startup (20 runs):** p50 = `3.889 ms`, p95 = `4.325 ms`
- **Idle Server RSS (`nmm serve`):** `5352 KiB` (`5.23 MiB`)
- **Validated Targets:** `x86_64-unknown-linux-gnu` (Unvalidated in this VM: `x86_64-apple-darwin, aarch64-apple-darwin, x86_64-pc-windows-msvc`)

## 2. Real Datasets & Hashes

| Dataset | Files | Logical Size | Manifest SHA-256 (prefix) |
|---|---:|---:|---|
| `longmemeval_s_cleaned.json` | 1 | 277.38 MB | `d6f21ea9d60a0d56...` |
| `swe_agent_parquet_0` | 1 | 89.18 MB | `5a395e8c7bb8ddc4...` |
| `swe_agent_parquet_1` | 1 | 94.80 MB | `fca106cce0f09891...` |
| `swesmith_parquet_0` | 1 | 248.85 MB | `ac76e9efe75978f8...` |
| `trajectories` | 13,340 | 871.67 MB | `6aee562a78e75fd5...` |
| `swesmith_trajs` | 3,013 | 369.83 MB | `6c6fe02c4091223f...` |
| `history` | 33,649 | 2063.37 MB | `2b4509499a7f95a2...` |
| `source` | 17,579 | 448.58 MB | `8d44e7864520b48e...` |

## 3. Primitive Micro-Benchmarks (2 vCPU Ceiling)

| Primitive | Throughput (MB/s) | Est. Cycles/Byte | Notes |
|---|---:|---:|---|
| `blake3_1thread_contiguous` | 2495.6 | 0.92 |  |
| `blake3_keyed_per_64KiB_chunk_1thread` | 2247.6 | 1.02 |  |
| `blake3_keyed_per_chunk_parallel` | 4323.8 | 0.53 |  |
| `blake3_rayon_contiguous` | 4865.8 | 0.47 |  |
| `fastcdc2020_avg16384_1thread` | 1630.1 | 1.41 | mean_chunk=20014 B |
| `fastcdc2020_avg65536_1thread` | 1640.3 | 1.40 | mean_chunk=81073 B |
| `fastcdc2020_avg65536_random_1thread` | 1631.5 | 1.41 | mean_chunk=81344 B |
| `fastcdc2020_avg8192_1thread` | 1600.8 | 1.44 | mean_chunk=9994 B |
| `zstd19_per_chunk_parallel_text` | 3.2 | 723.73 | ratio=5.09x |
| `zstd1_per_chunk_parallel_text` | 313.4 | 7.34 | ratio=3.91x |
| `zstd3_decompress_per_chunk_1thread_text` | 594.2 | 3.87 |  |
| `zstd3_decompress_per_chunk_parallel_text` | 1134.4 | 2.03 |  |
| `zstd3_per_chunk_parallel_text` | 287.8 | 7.99 | ratio=4.08x |
| `zstd3_random_parallel_probe_false` | 1061.8 | 2.17 |  |
| `zstd3_random_parallel_probe_true` | 1391.8 | 1.65 |  |
| `zstd9_per_chunk_parallel_text` | 42.2 | 54.47 | ratio=4.26x |

## 4. Ingestion Reproducibility (N=5 Independent Repetitions)

| Workload | Binary | Mean MB/s | Median MB/s | SD | Min–Max MB/s | Input/Physical | Peak RSS Med (MiB) | Random Read p95 (ms) | Verify / Mismatches |
|---|---|---:|---:|---:|---|---:|---:|---:|---|
| `traj_default` | Phase 1 (`61e7abe`) | 72.8 | 72.6 | 3.0 | 68.4–76.0 | **6.15×** | 155.7 | 0.80 | 0 / 0 |
| `traj_default` | Phase 1.1 (`4844e59`) | 75.0 | 70.2 | 12.6 | 68.4–97.4 | **6.15×** | 156.4 | 0.99 | 0 / 0 |
| `traj_g4m_l9` | Phase 1 (`61e7abe`) | 63.9 | 63.6 | 3.6 | 59.0–67.8 | **24.86×** | 181.7 | 2.01 | 0 / 0 |
| `traj_g4m_l9` | Phase 1.1 (`4844e59`) | 59.6 | 59.7 | 1.4 | 57.2–60.8 | **24.86×** | 178.0 | 2.12 | 0 / 0 |
| `history` | Phase 1 (`61e7abe`) | 92.9 | 93.6 | 2.5 | 89.0–95.7 | **141.20×** | 61.3 | 1.03 | 0 / 0 |
| `history` | Phase 1.1 (`4844e59`) | 93.1 | 92.0 | 4.4 | 89.1–99.4 | **141.20×** | 60.9 | 0.97 | 0 / 0 |
| `swesmith_g4m_l9` | Phase 1 (`61e7abe`) | 60.0 | 59.7 | 1.8 | 58.4–62.0 | **11.90×** | 141.5 | 4.03 | 0 / 0 |
| `swesmith_g4m_l9` | Phase 1.1 (`4844e59`) | 60.9 | 60.5 | 0.9 | 60.3–62.0 | **11.90×** | 144.3 | 3.98 | 0 / 0 |

## 5. Workstream A — Competitive Storage Evaluation

> **Methodology note:** All systems ingested identical real directories on the same host. Functional differences are explicit: Restic and BorgBackup include authenticated encryption (AES-256-CTR+Poly1305 / AES-256-CTR+HMAC); Git packfiles have no chunk-level encryption and require offline `git gc` delta-packing; `tar + zstd --long=27` has **no random access**; NMM provides content-addressed deduplication, keyed BLAKE3 integrity, atomic snapshots, and sub-millisecond random object reads.

### Dataset: `history` (33,649 files, 2063.37 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 14.61 MB | **141.20×** | 96.3 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 12.39 MB | **166.53×** | 95.8 | Yes | No (keyed BLAKE3) |
| `git_packed` | 5.98 MB | **345.29×** | 99.8 | Yes (object/pack) | No |
| `restic_auto` | 19.33 MB | **106.75×** | 27.0 | Yes | Yes (AEAD) |
| `borg_zstd3` | 16.75 MB | **123.16×** | 32.4 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 31.59 MB | **65.31×** | 419.4 | No (stream) | No |

### Dataset: `trajectories` (13,340 files, 871.67 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 141.63 MB | **6.15×** | 72.9 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 35.07 MB | **24.86×** | 63.1 | Yes | No (keyed BLAKE3) |
| `restic_auto` | 136.34 MB | **6.39×** | 57.0 | Yes | Yes (AEAD) |
| `borg_zstd3` | 135.99 MB | **6.41×** | 72.4 | Yes | Yes (AEAD) |
| `borg_zstd9` | 124.92 MB | **6.98×** | 22.6 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 35.32 MB | **24.68×** | 43.8 | No (stream) | No |

### Dataset: `source` (17,579 files, 448.58 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 69.46 MB | **6.46×** | 45.7 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 51.18 MB | **8.76×** | 33.6 | Yes | No (keyed BLAKE3) |
| `restic_auto` | 72.52 MB | **6.19×** | 47.7 | Yes | Yes (AEAD) |
| `borg_zstd3` | 70.60 MB | **6.35×** | 45.1 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 46.52 MB | **9.64×** | 33.8 | No (stream) | No |

## 6. Workstream B — Trajectory Compression Pareto Frontier

### 6.1 Completed Single-File Rollouts (Primary SWE-agent 871.7 MB vs Held-Out SWE-smith 369.8 MB)

| Strategy | SWE-agent Ratio | SWE-agent Size | SWE-smith Ratio (Held-Out) | SWE-smith Size | Random Access |
|---|---:|---:|---:|---:|---|
| `per_file_zstd3` | **6.55×** | 133.18 MB | **6.25×** | 59.18 MB | 1 file |
| `grouped_4m_zstd3` | **21.26×** | 41.00 MB | **9.60×** | 38.54 MB | <=4 MiB frame |
| `grouped_4m_zstd9` | **26.41×** | 33.01 MB | **12.15×** | 30.45 MB | <=4 MiB frame |
| `grouped_4m_zstd9_ldm` | **25.94×** | 33.60 MB | **11.92×** | 31.03 MB | <=4 MiB frame |
| `grouped_16m_zstd9_ldm` | **26.44×** | 32.97 MB | **12.71×** | 29.09 MB | <=16 MiB frame |
| `delta_depth1_sibling_zstd9` | **17.01×** | 51.24 MB | **8.99×** | 41.14 MB | 2 files (base+delta) |
| `event_dedup_grouped_4m_zstd3` | **20.17×** | 43.21 MB | **9.14×** | 40.47 MB | n/a |
| `event_dedup_grouped_4m_zstd9` | **24.08×** | 36.20 MB | **11.39×** | 32.46 MB | n/a |
| `event_dedup_grouped_4m_zstd9_ldm` | **23.62×** | 36.90 MB | **11.19×** | 33.04 MB | n/a |
| `event_dedup_grouped_16m_zstd9_ldm` | **23.62×** | 36.90 MB | **11.83×** | 31.27 MB | n/a |
| `whole_stream_zstd3_ldm` | **25.56×** | 34.10 MB | **10.90×** | 33.93 MB | none |
| `whole_stream_zstd9_ldm` | **30.60×** | 28.48 MB | **13.07×** | 28.30 MB | none |

### 6.2 Incremental Step-by-Step Checkpoints (80 Real SWE-agent Trajectories × 16 Steps = 1,253 Snapshots, 40.4 MB)

| Config | Physical Size | Input/Physical Ratio | Ingest (MB/s) | Random Read p95 (ms) | Verify / Mismatches |
|---|---:|---:|---:|---:|---|
| `per_snapshot_zstd3` (no cross-step dedup) | 7.59 MB | **5.32×** | 243.5 | n/a | 0 / 0 |
| NMM `cdc_64k_zstd3` | 7.22 MB | **5.67×** | 42.6 | 0.69 | 0 / 0 |
| NMM `cdc_grouped_4m_zstd9` | 1.14 MB | **36.06×** | 36.4 | 1.43 | 0 / 0 |

## 7. Workstream C — Extreme Multi-Namespace Retrieval (1.83M Real Fragment Occurrences)

Store contains 4 real namespaces (`source`, `swesmith`, `trajs`, `trajs_extra`): **53,942 real files (2.88 GB)**, **1,833,589 fragment occurrences**, **1,129,792 unique fragments** (zero synthetic duplication). Index build time: **60.2 s**.

### 7.1 Phase 1 Monolithic Index vs Phase 1.1 Per-Namespace Partitioned Index (Warm, 500 Queries/NS)

| Namespace | NS Fragments | Phase 1 Text p50 / p95 (ms) | Phase 1.1 Text p50 / p95 (ms) | Text p95 Speedup | Phase 1 Refs p95 (ms) | Phase 1.1 Refs p95 (ms) | Refs p95 Speedup |
|---|---:|---:|---:|---:|---:|---:|---:|
| `source` | 278,966 | 1.93 / 4.15 | **1.24 / 2.24** | **1.85×** | 3.12 | **1.10** | **2.85×** |
| `swesmith` | 172,930 | 3.23 / 6.33 | **1.52 / 3.45** | **1.84×** | 5.51 | **2.70** | **2.04×** |
| `trajs` | 266,989 | 4.93 / 11.99 | **1.45 / 5.08** | **2.36×** | 11.35 | **4.05** | **2.80×** |
| `extra` | 410,907 | 7.16 / 17.79 | **2.12 / 6.09** | **2.92×** | 16.99 | **5.38** | **3.16×** |

### 7.2 NMM vs SQLite FTS5 (Default & External-Content) vs Standalone Tantivy (Warm, With Text)

| Namespace | Engine | p50 (ms) | p95 (ms) | p99 (ms) | Disk Footprint | Known-Item@k | Speedup vs NMM |
|---|---|---:|---:|---:|---:|---:|---:|
| `source` | **NMM Phase 1.1** | 1.24 | **2.24** | 3.26 | 519.68 MB (all 4 NS) | 0.364 | 1.00× |
| `source` | Standalone Tantivy | 0.27 | 0.64 | 0.85 | 188.14 MB (1 NS) | 0.376 | 3.52× faster (no CAS) |
| `source` | SQLite FTS5 (default) | 19.77 | 104.65 | 184.74 | 496.55 MB (1 NS) | 0.372 | **46.7× slower** |
| `source` | SQLite FTS5 (ext-content) | 48.03 | 212.95 | 344.18 | 464.53 MB (1 NS) | 0.372 | **95.1× slower** |
| `swesmith` | **NMM Phase 1.1** | 1.52 | **3.45** | 4.78 | 519.68 MB (all 4 NS) | 0.320 | 1.00× |
| `swesmith` | Standalone Tantivy | 0.44 | 1.84 | 2.79 | 231.09 MB (1 NS) | 0.412 | 1.87× faster (no CAS) |
| `swesmith` | SQLite FTS5 (default) | 71.51 | 186.74 | 216.13 | 785.53 MB (1 NS) | 0.400 | **54.1× slower** |
| `swesmith` | SQLite FTS5 (ext-content) | 214.37 | 503.13 | 568.61 | 742.38 MB (1 NS) | 0.400 | **145.9× slower** |

### 7.3 Concurrency Sweep (1, 8, 32, 64, 128 Threads on 2 vCPUs)

| Namespace | Threads | QPS | p50 (ms) | p95 (ms) | p99 (ms) | Peak RSS (MiB) |
|---|---:|---:|---:|---:|---:|---:|
| `source` | 1 | 753 | 1.25 | 2.48 | 2.67 | 137.2 |
| `source` | 8 | 1340 | 1.47 | 14.92 | 29.89 | 140.6 |
| `source` | 32 | 1296 | 1.76 | 74.27 | 120.27 | 146.7 |
| `source` | 64 | 1245 | 1.67 | 146.49 | 170.29 | 151.4 |
| `source` | 128 | 1348 | 1.53 | 193.08 | 246.75 | 157.7 |
| `swesmith` | 1 | 557 | 1.56 | 3.71 | 4.90 | 108.3 |
| `swesmith` | 8 | 1099 | 1.90 | 19.26 | 26.08 | 111.5 |
| `swesmith` | 32 | 1102 | 2.05 | 67.73 | 89.00 | 118.4 |
| `swesmith` | 64 | 1081 | 1.86 | 140.78 | 185.43 | 122.7 |
| `swesmith` | 128 | 1080 | 1.79 | 243.68 | 297.61 | 130.3 |
| `trajs` | 1 | 506 | 1.51 | 5.99 | 7.80 | 143.5 |
| `trajs` | 8 | 1021 | 2.04 | 18.05 | 32.19 | 146.0 |
| `trajs` | 32 | 951 | 2.02 | 85.95 | 139.52 | 151.5 |
| `trajs` | 64 | 964 | 1.84 | 145.99 | 230.15 | 156.4 |
| `trajs` | 128 | 945 | 1.88 | 121.62 | 184.42 | 158.6 |
| `extra` | 1 | 395 | 1.92 | 5.98 | 10.02 | 191.1 |
| `extra` | 8 | 757 | 11.10 | 29.95 | 46.09 | 193.8 |
| `extra` | 32 | 704 | 24.07 | 119.13 | 190.51 | 199.3 |
| `extra` | 64 | 732 | 19.48 | 189.28 | 254.07 | 203.8 |
| `extra` | 128 | 713 | 6.83 | 308.68 | 462.39 | 210.8 |

## 8. LongMemEval (All 500 Real Questions, 470 Non-Abstention)

- **Citation Correctness:** **2,914 / 2,914 = 100.00% byte-exact** (0 mismatches)
- **Corpus:** 206,838 fragment occurrences (206,395 unique), mean haystack `124009` tokens

### 8.1 Session Recall & Query Latency

| System | Recall@1 (any) | Recall@3 (any) | Recall@5 (any) | Recall@10 (any) | Recall@5 (all) | p50 (ms) | p95 (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `nmm_fragments_bm25` | 0.843 | 0.930 | 0.953 | 0.972 | 0.817 | 1.74 | 2.05 |
| `baseline_fragment_bm25` | 0.862 | 0.940 | 0.962 | 0.977 | 0.826 | 0.58 | 2.06 |
| `baseline_session_bm25` | 0.874 | 0.943 | 0.962 | 0.977 | 0.836 | 0.66 | 3.21 |

### 8.2 Evidence Coverage Under Token Budgets

| System | 1,024 tokens | 2,048 tokens | 4,096 tokens | 8,192 tokens |
|---|---:|---:|---:|---:|
| `nmm_fragments` | 57.1% (998t) | 71.9% (2022t) | 81.5% (4070t) | 87.4% (8165t) |
| `baseline_fragments` | 55.6% (806t) | 72.2% (1847t) | 82.4% (3885t) | 88.0% (7981t) |
| `baseline_sessions_truncated` | 41.1% (1024t) | 50.5% (2048t) | 70.2% (4096t) | 85.3% (8186t) |

