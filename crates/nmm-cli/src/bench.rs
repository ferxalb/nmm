//! `nmm bench` — reproducible experiments (see docs/EXPERIMENTS.md for hypotheses and method).
//!
//! Every subcommand prints one JSON document to stdout containing the environment, the exact
//! parameters and the raw measurements. Nothing here simulates the engine: `ingest`, `search`
//! and `longmemeval` drive the real store and index; `chunking` evaluates algorithms in memory
//! and labels its metadata cost as *modelled* (the ingest experiment measures it for real).

use crate::anyhow_lite::{msg, Result};
use clap::Subcommand;
use nmm_core::chunker::{chunk_all, ChunkParams};
use nmm_core::codec::{self, Codec};
use nmm_core::hash::{Hash32, IdMap, Keys};
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_index::{Index, Query};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Subcommand)]
pub enum BenchCmd {
    /// Generate deterministic synthetic datasets (json, logs, trajectories, random, compressed, zipf-text).
    Gen {
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// Approximate MiB per dataset.
        #[arg(long, default_value_t = 256)]
        mib: usize,
        /// Comma-separated subset (default: all).
        #[arg(long)]
        only: Option<String>,
    },
    /// Primitive throughput on this host: BLAKE3, FastCDC, zstd levels, entropy probe.
    Micro {
        #[arg(long, default_value_t = 256)]
        mib: usize,
    },
    /// E1/E2: chunking × dedup × compression ablation (in memory) vs whole-file and whole-corpus zstd.
    Chunking {
        input: PathBuf,
        /// Also evaluate byte-grouping (BG4) for float tensors.
        #[arg(long)]
        bg4: bool,
        #[arg(long)]
        quick: bool,
    },
    /// E3: end-to-end ingest into a fresh store, then verify and reconstruct (warm and cold).
    Ingest {
        input: PathBuf,
        #[arg(long)]
        store: PathBuf,
        /// Treat each top-level subdirectory as a new version of the same keys (one commit each).
        #[arg(long)]
        versions: bool,
        #[arg(long, default_value_t = 65536)]
        chunk_avg: u32,
        #[arg(long, default_value_t = 3)]
        zstd_level: i32,
        /// Also measure a raw filesystem copy (write + fsync) baseline.
        #[arg(long)]
        raw_baseline: bool,
        /// Legacy Phase-0 path: one `put` per file (serial across objects). Ablation baseline.
        #[arg(long)]
        serial: bool,
        /// Namespace policy: compress runs of new chunks of one key directory in shared frames of up to this many bytes.
        #[arg(long, default_value_t = 0)]
        group_bytes: u32,
        /// Batch window (MiB of file data in memory) for the pipelined path.
        #[arg(long, default_value_t = 64)]
        window_mib: usize,
    },
    /// E4/E5: search latency (warm/cold), known-item success, selective-transfer savings, index size,
    /// with SQLite FTS5 on the same fragments as baseline.
    Search {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        ns: String,
        #[arg(long, default_value_t = 1000)]
        queries: usize,
        #[arg(short, default_value_t = 10)]
        k: usize,
        #[arg(long, default_value_t = 8192)]
        budget_bytes: usize,
        #[arg(long, default_value_t = 7)]
        seed: u64,
        #[arg(long)]
        fts5: bool,
        /// Also compare against standalone Tantivy (stored text, equivalent BM25/tokenization/fragmentation).
        #[arg(long)]
        standalone_tantivy: bool,
        /// Comma-separated concurrency levels to benchmark (e.g. 1,8,32,64,128).
        #[arg(long)]
        concurrency: Option<String>,
    },
    /// E6: LongMemEval retrieval quality and context cost (deterministic BM25, no LLM).
    Longmemeval {
        data: PathBuf,
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        limit: Option<usize>,
        /// Token budgets to evaluate (estimated 4 bytes/token).
        #[arg(long, default_value = "1024,2048,4096,8192")]
        budgets: String,
    },
}

pub fn env_info() -> Value {
    let cpu = std::fs::read_to_string("/proc/cpuinfo").ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string()))
        .unwrap_or_default();
    let mem = std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| s.lines().next().map(|l| l.to_string())).unwrap_or_default();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    json!({
        "cpu": cpu, "threads": rayon::current_num_threads(), "mem": mem, "kernel": kernel,
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "nmm_version": env!("CARGO_PKG_VERSION"), "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "zstd_lib": zstd::zstd_safe::version_string(),
    })
}

fn peak_rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(0)
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((p / 100.0) * (v.len() - 1) as f64).round() as usize;
    v[i]
}

fn lat_summary(v: &[f64]) -> Value {
    let mut v = v.to_vec();
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    json!({"n": v.len(), "mean_ms": mean, "p50_ms": pct(&mut v, 50.0), "p95_ms": pct(&mut v, 95.0), "p99_ms": pct(&mut v, 99.0), "max_ms": pct(&mut v, 100.0)})
}

/// Evict a file's clean pages from the page cache (cold-cache measurements without root).
fn drop_cache(_path: &Path) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        if let Ok(f) = std::fs::File::open(_path) {
            let _ = f.sync_all();
            unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
    }
}
fn drop_cache_tree(p: &Path) {
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() { drop_cache_tree(&path) } else { drop_cache(&path) }
        }
    }
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn rec(p: &Path, out: &mut Vec<PathBuf>) {
        let Ok(md) = std::fs::symlink_metadata(p) else { return };
        if md.is_file() {
            out.push(p.to_owned());
        } else if md.is_dir() {
            let mut es: Vec<_> = std::fs::read_dir(p).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            es.sort();
            for e in es {
                rec(&e, out);
            }
        }
    }
    rec(root, &mut out);
    out
}

pub fn run(cmd: BenchCmd) -> Result<()> {
    let out = match cmd {
        BenchCmd::Gen {
            out,
            seed,
            mib,
            only,
        } => generate(&out, seed, mib, only.as_deref())?,
        BenchCmd::Micro { mib } => micro(mib)?,
        BenchCmd::Chunking { input, bg4, quick } => chunking(&input, bg4, quick)?,
        BenchCmd::Ingest { input, store, versions, chunk_avg, zstd_level, raw_baseline, serial, group_bytes, window_mib } => ingest(&input, &store, versions, chunk_avg, zstd_level, raw_baseline, IngestOpts { serial, group_bytes, window: window_mib << 20 })?,
        BenchCmd::Search { store, ns, queries, k, budget_bytes, seed, fts5, standalone_tantivy, concurrency } => {
            search(&store, &ns, queries, k, budget_bytes, seed, fts5, standalone_tantivy, concurrency.as_deref())?
        }
        BenchCmd::Longmemeval { data, store, limit, budgets } => longmemeval(&data, &store, limit, &budgets)?,
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

// ------------------------------------------------------------------------------------ gen

const WORDS: &[&str] = &["the", "agent", "memory", "tool", "call", "result", "error", "user", "request", "response", "file", "search",
    "index", "query", "store", "context", "token", "budget", "plan", "step", "observation", "action", "retry", "timeout", "cache",
    "latency", "vector", "chunk", "segment", "manifest", "commit", "version", "snapshot", "namespace", "tenant", "object", "range",
    "compress", "decompress", "hash", "verify", "deploy", "server", "client", "database", "schema", "migration", "test", "build",
    "release", "config", "metric", "trace", "log", "warning", "info", "debug", "billing", "invoice", "customer", "order", "payment"];

fn zipf_word(r: &mut ChaCha8Rng, vocab: &[String]) -> usize {
    // Approximate Zipf(s≈1) sampling via inverse CDF on log scale.
    let u: f64 = r.random();
    let n = vocab.len() as f64;
    (((n + 1.0).powf(u) - 1.0) as usize).min(vocab.len() - 1)
}

fn generate(out: &Path, seed: u64, mib: usize, only: Option<&str>) -> Result<Value> {
    std::fs::create_dir_all(out)?;
    let want = |n: &str| only.map(|o| o.split(',').any(|x| x == n)).unwrap_or(true);
    let target = mib << 20;
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    let mut made = serde_json::Map::new();
    let t0 = Instant::now();
    if want("json") {
        // API event records (JSONL), 64 files.
        let d = out.join("json");
        std::fs::create_dir_all(&d)?;
        let per = target / 64;
        for f in 0..64 {
            let mut s = String::with_capacity(per + 1024);
            let mut ts = 1_700_000_000_000u64 + f as u64 * 86_400_000;
            while s.len() < per {
                ts += r.random_range(1..5000);
                let user = r.random_range(0..5000);
                let ev = ["page_view", "click", "purchase", "login", "logout", "search", "tool_call"][r.random_range(0..7)];
                let status = [200, 200, 200, 200, 201, 404, 500][r.random_range(0..7)];
                s.push_str(&format!("{{\"ts\":{ts},\"event\":\"{ev}\",\"user_id\":\"u_{user:05}\",\"session\":\"{:016x}\",\"status\":{status},\"latency_ms\":{},\"region\":\"{}\",\"ua\":\"Mozilla/5.0 (X11; Linux x86_64)\",\"props\":{{\"plan\":\"{}\",\"items\":{}}}}}\n",
                    r.random::<u64>() >> (r.random_range(0..3) * 8), r.random_range(1..900), ["us-east-1", "eu-west-1", "ap-south-1"][r.random_range(0..3)],
                    ["free", "pro", "team"][r.random_range(0..3)], r.random_range(0..20)));
            }
            std::fs::write(d.join(format!("events-{f:03}.jsonl")), s)?;
        }
        made.insert("json".into(), json!("API event records, 64 JSONL files"));
    }
    if want("logs") {
        let d = out.join("logs");
        std::fs::create_dir_all(&d)?;
        let per = target / 32;
        let comps = ["api", "worker", "scheduler", "db", "cache", "auth"];
        for f in 0..32 {
            let mut s = String::with_capacity(per + 1024);
            let mut t = 1_700_000_000.0f64 + f as f64 * 3600.0;
            while s.len() < per {
                t += r.random::<f64>() * 0.05;
                let lvl = ["INFO", "INFO", "INFO", "DEBUG", "WARN", "ERROR"][r.random_range(0..6)];
                let c = comps[r.random_range(0..comps.len())];
                let msg = match r.random_range(0..5) {
                    0 => format!("request id={:08x} path=/v1/{}/{} status={} dur={}ms", r.random::<u32>(), WORDS[r.random_range(0..WORDS.len())], r.random_range(0..10000), [200, 200, 404, 500][r.random_range(0..4)], r.random_range(1..2000)),
                    1 => format!("connection pool size={} idle={} waiting={}", r.random_range(1..64), r.random_range(0..32), r.random_range(0..8)),
                    2 => format!("job {} finished in {:.3}s items={}", r.random::<u16>(), r.random::<f32>() * 10.0, r.random_range(0..1000)),
                    3 => format!("cache {} key=user:{} ttl={}", ["hit", "miss"][r.random_range(0..2)], r.random_range(0..100000), r.random_range(60..3600)),
                    _ => format!("retrying operation {} attempt={} backoff={}ms", WORDS[r.random_range(0..WORDS.len())], r.random_range(1..5), r.random_range(10..5000)),
                };
                s.push_str(&format!("{t:.6} {lvl:5} [{c}] {msg}\n"));
            }
            std::fs::write(d.join(format!("service-{f:03}.log")), s)?;
        }
        made.insert("logs".into(), json!("service logs, 32 files"));
    }
    if want("trajectories") {
        // Agent trajectories saved the way many frameworks persist them: one file per step holding
        // the full message history so far (system prompt + tool schema + growing transcript).
        let d = out.join("trajectories");
        std::fs::create_dir_all(&d)?;
        let system: String = (0..400).map(|i| format!("Rule {i}: the agent must {} the {} before {}.\n", WORDS[i % WORDS.len()], WORDS[(i * 7) % WORDS.len()], WORDS[(i * 13) % WORDS.len()])).collect();
        let mut total = 0usize;
        let mut traj = 0;
        while total < target {
            let mut hist = format!("{{\"system\": {:?}, \"messages\": [\n", system);
            for step in 0..r.random_range(10..40) {
                let n = r.random_range(20..200);
                let content: Vec<&str> = (0..n).map(|_| WORDS[r.random_range(0..WORDS.len())]).collect();
                let role = ["user", "assistant", "tool"][step % 3];
                hist.push_str(&format!("  {{\"role\": \"{role}\", \"step\": {step}, \"content\": {:?}}},\n", content.join(" ")));
                let file = format!("{hist}]}}\n");
                total += file.len();
                std::fs::write(d.join(format!("traj-{traj:04}-step-{step:03}.json")), file)?;
            }
            traj += 1;
        }
        made.insert("trajectories".into(), json!(format!("{traj} trajectories, one full-history file per step")));
    }
    if want("random") {
        let d = out.join("random");
        std::fs::create_dir_all(&d)?;
        for f in 0..8 {
            let mut v = vec![0u8; target / 8];
            r.fill(&mut v[..]);
            std::fs::write(d.join(format!("rand-{f}.bin")), v)?;
        }
        made.insert("random".into(), json!("ChaCha8 bytes, 8 files"));
    }
    if want("compressed") {
        // Already-compressed artefacts: zstd -19 of generated text (stands in for media/archives).
        let d = out.join("compressed");
        std::fs::create_dir_all(&d)?;
        let mut done = 0;
        let mut i = 0;
        while done < target {
            let mut s = String::new();
            while s.len() < 8 << 20 {
                let n = r.random_range(5..30);
                for _ in 0..n {
                    s.push_str(WORDS[r.random_range(0..WORDS.len())]);
                    s.push(' ');
                }
                s.push_str(&format!("{}\n", r.random::<u64>()));
            }
            let c = zstd::bulk::compress(s.as_bytes(), 19)?;
            done += c.len();
            std::fs::write(d.join(format!("archive-{i:03}.zst")), c)?;
            i += 1;
        }
        made.insert("compressed".into(), json!("zstd -19 archives of generated text"));
    }
    if want("zipf-text") {
        // Scale corpus for latency tests only (not for quality): Zipfian vocabulary of 60k
        // pseudo-words, sentences grouped into documents of 4–64 KiB.
        let d = out.join("zipf-text");
        std::fs::create_dir_all(&d)?;
        let mut vocab: Vec<String> = WORDS.iter().map(|w| w.to_string()).collect();
        let syl = ["ka", "ri", "mo", "zen", "tal", "vor", "lu", "pex", "dra", "qui", "sol", "ne", "bra", "tor", "fi", "gan"];
        while vocab.len() < 60_000 {
            let n = r.random_range(2..5);
            vocab.push((0..n).map(|_| syl[r.random_range(0..syl.len())]).collect());
        }
        let mut total = 0;
        let mut doc = 0;
        while total < target {
            let size = r.random_range(4096..65536);
            let mut s = String::with_capacity(size + 256);
            while s.len() < size {
                let n = r.random_range(6..25);
                for j in 0..n {
                    if j > 0 { s.push(' ') }
                    s.push_str(&vocab[zipf_word(&mut r, &vocab)]);
                }
                s.push_str(".\n");
            }
            total += s.len();
            let dir = d.join(format!("{:03}", doc / 1000));
            if doc % 1000 == 0 {
                std::fs::create_dir_all(&dir)?;
            }
            std::fs::write(dir.join(format!("doc-{doc:06}.txt")), s)?;
            doc += 1;
        }
        made.insert("zipf-text".into(), json!(format!("{doc} synthetic Zipf documents")));
    }
    Ok(json!({"experiment": "gen", "seed": seed, "mib_each": mib, "datasets": made, "elapsed_s": t0.elapsed().as_secs_f64(), "env": env_info()}))
}

// ------------------------------------------------------------------------------------ micro

fn micro(mib: usize) -> Result<Value> {
    let n = mib << 20;
    let mut r = ChaCha8Rng::seed_from_u64(1);
    // Text-like input: words from a vocabulary (compressible ~3-4x), and random input.
    let mut text = Vec::with_capacity(n + 64);
    while text.len() < n {
        text.extend_from_slice(WORDS[r.random_range(0..WORDS.len())].as_bytes());
        text.push(if r.random_range(0..12) == 0 { b'\n' } else { b' ' });
    }
    text.truncate(n);
    let mut rnd = vec![0u8; n];
    r.fill(&mut rnd[..]);
    let ghz = 2.3; // nominal clock of the benchmark host; cycles/byte are estimates from wall time
    let rate = |bytes: usize, s: f64| json!({"MBps": bytes as f64 / s / 1e6, "cycles_per_byte_est": s * ghz * 1e9 / bytes as f64});
    let mut res = serde_json::Map::new();
    let keys = Keys::from_tenant_key(&[7; 32]);

    let t = Instant::now();
    let h = blake3::hash(&text);
    res.insert("blake3_1thread_contiguous".into(), rate(n, t.elapsed().as_secs_f64()));
    let t = Instant::now();
    let mut hh = blake3::Hasher::new();
    hh.update_rayon(&text);
    assert_eq!(hh.finalize(), h);
    res.insert("blake3_rayon_contiguous".into(), rate(n, t.elapsed().as_secs_f64()));
    let chunks = chunk_all(&text, ChunkParams::DEFAULT);
    let t = Instant::now();
    let ids: Vec<Hash32> = chunks.iter().map(|&(o, l)| keys.chunk_id(&text[o..o + l])).collect();
    res.insert("blake3_keyed_per_64KiB_chunk_1thread".into(), rate(n, t.elapsed().as_secs_f64()));
    let t = Instant::now();
    let ids2: Vec<Hash32> = chunks.par_iter().map(|&(o, l)| keys.chunk_id(&text[o..o + l])).collect();
    assert_eq!(ids, ids2);
    res.insert("blake3_keyed_per_chunk_parallel".into(), rate(n, t.elapsed().as_secs_f64()));
    for avg in [8192u32, 16384, 65536] {
        let p = ChunkParams { min: avg / 4, avg, max: avg * 4 };
        let t = Instant::now();
        let c = chunk_all(&text, p);
        let s = t.elapsed().as_secs_f64();
        let mut v = rate(n, s);
        v["chunks"] = c.len().into();
        v["mean_chunk"] = (n / c.len().max(1)).into();
        res.insert(format!("fastcdc2020_avg{avg}_1thread"), v);
    }
    let t = Instant::now();
    let c = chunk_all(&rnd, ChunkParams::DEFAULT);
    let mut v = rate(n, t.elapsed().as_secs_f64());
    v["mean_chunk"] = (n / c.len().max(1)).into();
    res.insert("fastcdc2020_avg65536_random_1thread".into(), v);
    for level in [1, 3, 9, 19] {
        let sample = &text[..n.min(64 << 20)];
        let t = Instant::now();
        let out: Vec<(Codec, Vec<u8>)> = chunk_all(sample, ChunkParams::DEFAULT).par_iter().map(|&(o, l)| {
            let mut v = Vec::new();
            (codec::compress(&sample[o..o + l], level, false, &mut v), v)
        }).collect();
        let s = t.elapsed().as_secs_f64();
        let clen: usize = out.iter().map(|(c, v)| if *c == Codec::Raw { 0 } else { v.len() }).sum();
        let mut v = rate(sample.len(), s);
        v["ratio"] = (sample.len() as f64 / clen.max(1) as f64).into();
        v["threads"] = rayon::current_num_threads().into();
        res.insert(format!("zstd{level}_per_chunk_parallel_text"), v);
        if level == 3 {
            // decompression
            let chunks = chunk_all(sample, ChunkParams::DEFAULT);
            let t = Instant::now();
            out.par_iter().zip(chunks.par_iter()).for_each(|((c, v), &(_, l))| {
                let mut dst = vec![0u8; l];
                if *c == Codec::Zstd { codec::decompress_into(*c, v, &mut dst).unwrap() }
            });
            res.insert("zstd3_decompress_per_chunk_parallel_text".into(), rate(sample.len(), t.elapsed().as_secs_f64()));
            let t = Instant::now();
            for ((c, v), &(_, l)) in out.iter().zip(chunks.iter()) {
                let mut dst = vec![0u8; l];
                if *c == Codec::Zstd { codec::decompress_into(*c, v, &mut dst).unwrap() }
            }
            res.insert("zstd3_decompress_per_chunk_1thread_text".into(), rate(sample.len(), t.elapsed().as_secs_f64()));
        }
    }
    // zstd on random data with and without the entropy probe.
    let sample = &rnd[..n.min(64 << 20)];
    for probe in [false, true] {
        let t = Instant::now();
        let raw = chunk_all(sample, ChunkParams::DEFAULT).par_iter().filter(|&&(o, l)| {
            let mut v = Vec::new();
            codec::compress(&sample[o..o + l], 3, probe, &mut v) == Codec::Raw
        }).count();
        let mut v = rate(sample.len(), t.elapsed().as_secs_f64());
        v["stored_raw_chunks"] = raw.into();
        res.insert(format!("zstd3_random_parallel_probe_{probe}"), v);
    }
    Ok(json!({"experiment": "micro", "bytes": n, "nominal_ghz": ghz, "results": res, "env": env_info()}))
}

// ------------------------------------------------------------------------------------ chunking

/// Byte-grouping transform (Xet's BG4): bytes at position i%4 grouped together, which places the
/// exponent/high bytes of bf16/fp32 values next to each other.
fn bg4(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for g in 0..4 {
        out.extend(data.iter().skip(g).step_by(4));
    }
    out
}

struct FileData {
    bytes: Vec<u8>,
}

fn chunking(input: &Path, with_bg4: bool, quick: bool) -> Result<Value> {
    let files = walk(input);
    let t = Instant::now();
    let data: Vec<FileData> = files.par_iter().map(|p| FileData { bytes: std::fs::read(p).unwrap_or_default() }).collect();
    let load_s = t.elapsed().as_secs_f64();
    let total: u64 = data.iter().map(|f| f.bytes.len() as u64).sum();
    let mut rows = Vec::new();
    let keys = Keys::from_tenant_key(&[9; 32]);

    // Whole-file zstd (random access per file only; no cross-file dedup).
    for level in if quick { vec![3] } else { vec![1, 3, 9] } {
        let t = Instant::now();
        let c: u64 = data.par_iter().map(|f| zstd::bulk::compress(&f.bytes, level).map(|v| v.len() as u64).unwrap_or(0)).sum();
        let s = t.elapsed().as_secs_f64();
        rows.push(json!({"config": format!("zstd-{level} per file"), "stored": c, "metadata_modelled": files.len() * 64, "total": c + files.len() as u64 * 64,
            "ratio": total as f64 / (c + files.len() as u64 * 64) as f64, "MBps": total as f64 / s / 1e6, "random_access": "file"}));
    }
    // Whole-corpus stream with long-distance matching: strongest redundancy baseline, no random access.
    {
        let t = Instant::now();
        let mut enc = zstd::stream::Encoder::new(Vec::new(), 3)?;
        enc.long_distance_matching(true)?;
        enc.window_log(27)?;
        for f in &data {
            enc.write_all(&f.bytes)?;
        }
        let c = enc.finish()?.len() as u64;
        let s = t.elapsed().as_secs_f64();
        rows.push(json!({"config": "zstd-3 --long=27 whole corpus (tar-like)", "stored": c, "metadata_modelled": 0, "total": c,
            "ratio": total as f64 / c as f64, "MBps": total as f64 / s / 1e6, "random_access": "none (must decompress from start)", "threads": 1}));
    }

    let mut configs: Vec<(String, Option<ChunkParams>, i32, bool)> = vec![("fixed-64KiB".into(), None, 3, false)];
    let avgs: &[u32] = if quick { &[16384, 65536] } else { &[4096, 8192, 16384, 32768, 65536, 131072] };
    for &a in avgs {
        configs.push((format!("fastcdc-{}KiB", a / 1024), Some(ChunkParams { min: a / 4, avg: a, max: a * 4 }), 3, false));
    }
    if !quick {
        configs.push(("fastcdc-64KiB zstd-1".into(), Some(ChunkParams::DEFAULT), 1, false));
        configs.push(("fastcdc-64KiB zstd-9".into(), Some(ChunkParams::DEFAULT), 9, false));
    }
    configs.push(("fastcdc-16KiB +dict".into(), Some(ChunkParams { min: 4096, avg: 16384, max: 65536 }), 3, true));
    configs.push(("fastcdc-64KiB +dict".into(), Some(ChunkParams::DEFAULT), 3, true));

    for (name, params, level, dict) in configs {
        let t = Instant::now();
        // 1. chunk + hash per file in parallel
        let per_file: Vec<Vec<(Hash32, usize, usize)>> = data.par_iter().map(|f| {
            let bounds: Vec<(usize, usize)> = match params {
                Some(p) => chunk_all(&f.bytes, p),
                None => (0..f.bytes.len()).step_by(65536).map(|o| (o, 65536.min(f.bytes.len() - o))).collect(),
            };
            bounds.into_iter().map(|(o, l)| (keys.chunk_id(&f.bytes[o..o + l]), o, l)).collect()
        }).collect();
        let t_chunk = t.elapsed().as_secs_f64();
        // 2. global dedup
        let mut uniq: IdMap<(usize, usize, usize)> = IdMap::default();
        let mut refs = 0u64;
        for (fi, cs) in per_file.iter().enumerate() {
            for &(id, o, l) in cs {
                refs += 1;
                uniq.entry(id).or_insert((fi, o, l));
            }
        }
        let uniq_v: Vec<(usize, usize, usize)> = uniq.values().copied().collect();
        let unique_bytes: u64 = uniq_v.iter().map(|x| x.2 as u64).sum();
        // 3. optional dictionary trained on a sample of unique chunks
        let (dict_bytes, dict_s) = if dict {
            let td = Instant::now();
            let mut samples: Vec<&[u8]> = Vec::new();
            let step = (uniq_v.len() / 4000).max(1);
            for &(fi, o, l) in uniq_v.iter().step_by(step) {
                samples.push(&data[fi].bytes[o..o + l.min(16384)]);
            }
            let d = zstd::dict::from_samples(&samples, 112_640).unwrap_or_default();
            (d, td.elapsed().as_secs_f64())
        } else {
            (Vec::new(), 0.0)
        };
        // 4. compress unique chunks independently (random access per chunk)
        let stored: u64 = uniq_v.par_iter().map_init(
            || if dict_bytes.is_empty() { zstd::bulk::Compressor::new(level).unwrap() } else { zstd::bulk::Compressor::with_dictionary(level, &dict_bytes).unwrap() },
            |cc, &(fi, o, l)| {
                let src = &data[fi].bytes[o..o + l];
                if codec::sample_entropy(src) > codec::ENTROPY_SKIP {
                    return l as u64;
                }
                let c = cc.compress(src).map(|v| v.len()).unwrap_or(l);
                if c + c / 32 < l { c as u64 } else { l as u64 }
            }).sum();
        let s = t.elapsed().as_secs_f64();
        // Metadata model = NMM format 1: 48 B per unique chunk (segment entry) + 34 B per chunk
        // reference (id + varint len) + 80 B per object + dictionary.
        let meta = uniq_v.len() as u64 * 48 + refs * 34 + files.len() as u64 * 80 + dict_bytes.len() as u64;
        rows.push(json!({
            "config": name, "chunks": refs, "unique_chunks": uniq_v.len(), "unique_bytes": unique_bytes,
            "dedup_ratio": total as f64 / unique_bytes.max(1) as f64, "stored": stored, "compression_ratio": unique_bytes as f64 / stored.max(1) as f64,
            "metadata_modelled": meta, "total": stored + meta, "ratio": total as f64 / (stored + meta) as f64,
            "MBps": total as f64 / s / 1e6, "chunk_hash_s": t_chunk, "dict_train_s": dict_s, "random_access": "chunk", "threads": rayon::current_num_threads()
        }));
        eprintln!("{}", rows.last().unwrap());
    }
    if with_bg4 {
        // Float-tensor ablation: zstd-3 per 64 KiB chunk with and without BG4.
        for (name, tf) in [("plain", false), ("bg4", true)] {
            let t = Instant::now();
            let stored: u64 = data.par_iter().map(|f| {
                chunk_all(&f.bytes, ChunkParams::DEFAULT).par_iter().map(|&(o, l)| {
                    let src = &f.bytes[o..o + l];
                    let buf;
                    let src = if tf { buf = bg4(src); &buf[..] } else { src };
                    zstd::bulk::compress(src, 3).map(|v| v.len().min(l) as u64).unwrap_or(l as u64)
                }).sum::<u64>()
            }).sum();
            let s = t.elapsed().as_secs_f64();
            rows.push(json!({"config": format!("tensor fastcdc-64KiB zstd-3 {name}"), "stored": stored, "ratio": total as f64 / stored as f64, "MBps": total as f64 / s / 1e6}));
        }
    }
    Ok(json!({"experiment": "chunking", "input": input.display().to_string(), "files": files.len(), "bytes": total, "load_s": load_s,
        "note": "in-memory; metadata is modelled from the NMM format (see `ingest` for measured on-disk overhead)", "rows": rows, "env": env_info()}))
}

// ------------------------------------------------------------------------------------ ingest

struct IngestOpts {
    serial: bool,
    group_bytes: u32,
    window: usize,
}

fn ingest(input: &Path, store_dir: &Path, versions: bool, chunk_avg: u32, level: i32, raw_baseline: bool, o: IngestOpts) -> Result<Value> {
    if store_dir.exists() {
        return Err(msg(format!("{} exists; use a fresh path", store_dir.display())));
    }
    // Plan: list of (commit group, key, path)
    let mut groups: Vec<Vec<(String, PathBuf)>> = Vec::new();
    if versions {
        let mut subs: Vec<PathBuf> = std::fs::read_dir(input)?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subs.sort();
        for s in subs {
            groups.push(walk(&s).into_iter().map(|f| (f.strip_prefix(&s).unwrap().to_string_lossy().replace('\\', "/"), f)).collect());
        }
    } else {
        groups.push(walk(input).into_iter().map(|f| (f.strip_prefix(input).unwrap().to_string_lossy().replace('\\', "/"), f)).collect());
    }
    let total: u64 = groups.iter().flatten().map(|(_, p)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
    let nfiles: usize = groups.iter().map(|g| g.len()).sum();
    let mut res = json!({"experiment": "ingest", "input": input.display().to_string(), "versions_mode": versions, "commits": groups.len(),
        "files": nfiles, "input_bytes": total, "chunk_avg": chunk_avg, "zstd_level": level,
        "serial": o.serial, "group_bytes": o.group_bytes, "window_bytes": o.window});

    if raw_baseline {
        let dst = store_dir.with_extension("rawcopy");
        let _ = std::fs::remove_dir_all(&dst);
        drop_cache_tree(input);
        let t = Instant::now();
        for (gi, g) in groups.iter().enumerate() {
            for (k, p) in g {
                let to = dst.join(gi.to_string()).join(k);
                std::fs::create_dir_all(to.parent().unwrap())?;
                std::fs::copy(p, &to)?;
                std::fs::File::open(&to)?.sync_all()?;
            }
        }
        let s = t.elapsed().as_secs_f64();
        res["raw_copy_fsync"] = json!({"elapsed_s": s, "MBps": total as f64 / s / 1e6, "physical_bytes": total});
        let _ = std::fs::remove_dir_all(&dst);
    }

    let mut cfg = StoreConfig { chunk: ChunkParams { min: chunk_avg / 4, avg: chunk_avg, max: chunk_avg * 4 }, zstd_level: level, ..Default::default() };
    if o.group_bytes > 0 {
        cfg.features.push("group-frames".into());
        cfg.policies.insert("data".into(), nmm_core::NsPolicy { group_bytes: Some(o.group_bytes), ..Default::default() });
    }
    Store::init_local(store_dir, cfg)?;
    let s = Store::open_local_writer(store_dir)?;
    drop_cache_tree(input);
    let t = Instant::now();
    let mut commit_ms = Vec::new();
    for g in &groups {
        let tc = Instant::now();
        let mut tx = s.begin()?;
        if o.serial {
            for (k, p) in g {
                tx.put("data", k, &mut std::fs::File::open(p)?, vec![])?;
            }
        } else {
            tx.put_files("data", g, o.window)?;
        }
        tx.commit()?;
        commit_ms.push(tc.elapsed().as_secs_f64() * 1e3);
    }
    let ingest_s = t.elapsed().as_secs_f64();
    let st = s.stats()?;
    res["ingest"] = json!({"elapsed_s": ingest_s, "MBps": total as f64 / ingest_s / 1e6, "peak_rss_kib": peak_rss_kib(),
        "commit_latency": lat_summary(&commit_ms)});
    res["stats"] = serde_json::to_value(&st)?;
    // Ratio against the bytes the client actually sent (identical re-puts are idempotent and do
    // not create versions, so the store's own logical counters would understate the input).
    res["hypothesis_2GiB_to_120MiB"] = json!({"input_GiB": total as f64 / (1u64 << 30) as f64, "physical_MiB": st.physical_bytes as f64 / (1u64 << 20) as f64,
        "input_over_physical": total as f64 / st.physical_bytes as f64, "required_ratio": 2048.0 / 120.0});
    drop(s);

    // Verify (deep) — every frame decoded and re-hashed.
    let s = Store::open_local(store_dir)?;
    let t = Instant::now();
    let v = s.verify(true)?;
    res["verify"] = json!({"elapsed_s": t.elapsed().as_secs_f64(), "errors": v.errors.len(), "chunks": v.chunks_verified, "bytes": v.bytes_verified,
        "MBps": v.bytes_verified as f64 / t.elapsed().as_secs_f64() / 1e6});

    // Random single-object reads (the agent access pattern): seeded sample, cold cache, verify on.
    {
        let all: Vec<_> = s.namespaces().iter().flat_map(|ns| s.all_versions_since(ns, 0)).filter(|o| !o.deleted).collect();
        let mut rng = ChaCha8Rng::seed_from_u64(7);
        let n = 2000.min(all.len());
        drop_cache_tree(store_dir);
        let before = s.backend().io_stats();
        let (mut lat, mut got) = (Vec::with_capacity(n), 0u64);
        for _ in 0..n {
            let o = &all[rng.random_range(0..all.len())];
            let t = Instant::now();
            let b = s.read_range(o, 0, o.size)?;
            lat.push(t.elapsed().as_secs_f64() * 1e3);
            got += b.len() as u64;
        }
        let after = s.backend().io_stats();
        res["random_object_read"] = json!({"n": n, "latency": lat_summary(&lat), "returned_bytes": got, "backend_read_bytes": after.read_bytes - before.read_bytes,
            "backend_read_ops": after.read_ops - before.read_ops, "read_amplification_compressed": (after.read_bytes - before.read_bytes) as f64 / got as f64});
    }

    // Reconstruction of every version: cold (page cache evicted) and warm, verify on/off.
    let all: Vec<_> = s.namespaces().iter().flat_map(|ns| s.all_versions_since(ns, 0)).filter(|o| !o.deleted).collect();
    let recon_bytes: u64 = all.iter().map(|o| o.size).sum();
    let mut recon = serde_json::Map::new();
    for (label, cold, verify) in [("cold_verify", true, true), ("warm_verify", false, true), ("warm_noverify", false, false)] {
        let mut s2 = Store::open_local(store_dir)?;
        s2.verify_reads = verify;
        if cold {
            drop_cache_tree(&store_dir.join("seg"));
        }
        let t = Instant::now();
        // Objects are reconstructed concurrently (as a client would fetch many files), each with
        // bounded memory; within an object frames also decode in parallel.
        let bytes: u64 = all.par_iter().map(|o| s2.read_to(o, &mut std::io::sink()).unwrap()).sum();
        let el = t.elapsed().as_secs_f64();
        recon.insert(label.into(), json!({"elapsed_s": el, "MBps": bytes as f64 / el / 1e6}));
    }
    // Sequential single large-object stream (largest version), warm.
    if let Some(big) = all.iter().max_by_key(|o| o.size) {
        let t = Instant::now();
        s.read_to(big, &mut std::io::sink())?;
        let el = t.elapsed().as_secs_f64();
        recon.insert("largest_object_stream".into(), json!({"bytes": big.size, "elapsed_s": el, "MBps": big.size as f64 / el / 1e6}));
    }
    res["reconstruct"] = json!({"bytes": recon_bytes, "runs": recon});

    // Byte-for-byte correctness of every version against the source files.
    let t = Instant::now();
    let mut mismatches = 0u64;
    for (gi, g) in groups.iter().enumerate() {
        let ok: usize = g.par_iter().map(|(k, p)| {
            let Ok(o) = s.head("data", k, Selector::AsOfSeq((gi + 1) as u64)) else { return 1 };
            let mut got = Vec::with_capacity(o.size as usize);
            s.read_to(&o, &mut got).unwrap();
            (got != std::fs::read(p).unwrap()) as usize
        }).sum();
        mismatches += ok as u64;
    }
    res["byte_for_byte"] = json!({"files_checked": nfiles, "mismatches": mismatches, "elapsed_s": t.elapsed().as_secs_f64()});
    res["env"] = env_info();
    Ok(res)
}

// ------------------------------------------------------------------------------------ search

fn words_of(t: &str) -> Vec<&str> {
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 4 && w.chars().all(|c| c.is_alphabetic())).collect()
}

fn search(
    store_dir: &Path,
    ns: &str,
    nq: usize,
    k: usize,
    budget: usize,
    seed: u64,
    fts5: bool,
    standalone_tantivy: bool,
    concurrency: Option<&str>,
) -> Result<Value> {
    let s = std::sync::Arc::new(Store::open_local(store_dir)?);
    let ixdir = crate::index_dir(store_dir);
    let ix = std::sync::Arc::new(Index::open_or_create(&ixdir)?);
    let tu = Instant::now();
    let upd = ix.update(&s)?;
    let update_s = tu.elapsed().as_secs_f64();
    let st = s.stats()?;
    // Deterministic query sampling: random visible object, random fragment-sized window, 2–3 words.
    let objs: Vec<_> = s.list(ns, "", Selector::Latest).into_iter().filter(|o| o.size > 64).collect();
    if objs.is_empty() {
        return Err(msg(format!("namespace {ns} is empty")));
    }
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    let mut queries: Vec<(String, String, u64)> = Vec::new(); // (query, key, offset)
    let mut tries = 0;
    while queries.len() < nq && tries < nq * 20 {
        tries += 1;
        let o = &objs[r.random_range(0..objs.len())];
        let off = r.random_range(0..o.size.saturating_sub(1).max(1));
        let b = s.read_range(o, off, 600)?;
        let t = String::from_utf8_lossy(&b);
        let ws = words_of(&t);
        if ws.len() < 6 {
            continue;
        }
        let i = r.random_range(1..ws.len() - 3);
        let n = r.random_range(2..=3);
        queries.push((ws[i..i + n].join(" "), o.key.clone(), off));
    }
    // Per-stage breakdown (engine-measured): index (Tantivy top-k), resolve (fragment -> visible
    // occurrence), fetch (CAS read + decode + verify). Summed over the measured pass.
    let stage = std::cell::RefCell::new([0u64; 4]);
    let occ = std::cell::RefCell::new(0u64);
    let objs = std::cell::RefCell::new(HashMap::<String, Vec<u8>>::new());
    let source_contains = |src: &str, hk: &str, hv: u64, off: u64, len: u32| -> bool {
        let Ok(frag) = s.get_bytes(ns, hk, Selector::Version(hv)).map(|b| b[off as usize..off as usize + len as usize].to_vec()) else { return false };
        let mut m = objs.borrow_mut();
        let body = m.entry(src.to_string()).or_insert_with(|| s.get_bytes(ns, src, Selector::Latest).unwrap_or_default());
        !frag.is_empty() && body.windows(frag.len()).any(|w| w == &frag[..])
    };
    let run = |fetch: bool, budget: usize| -> Result<(Vec<f64>, u64, u64, u64, (Vec<u64>, Vec<u64>))> {
        *stage.borrow_mut() = [0; 4];
        let mut lat = Vec::new();
        let mut success = 0;
        let mut success_occ = 0u64;
        let mut delivered = 0;
        let mut io_before = s.backend().io_stats().read_bytes;
        let mut io_bytes = 0;
        let mut full_object_bytes = Vec::new();
        let mut full_object_stored = Vec::new();
        for (qt, key, _) in &queries {
            let mut q = Query::new(ns, qt);
            q.k = k;
            q.fetch = fetch;
            q.budget_bytes = budget;
            let t = Instant::now();
            let resp = ix.search(&s, &q)?;
            lat.push(t.elapsed().as_secs_f64() * 1e3);
            {
                let mut st = stage.borrow_mut();
                st[0] += resp.timings.index_us;
                st[1] += resp.timings.resolve_us;
                st[2] += resp.timings.fetch_us;
                st[3] += resp.timings.total_us;
            }
            let io_after = s.backend().io_stats().read_bytes;
            io_bytes += io_after - io_before;
            io_before = io_after;
            if resp.hits.iter().any(|h| &h.key == key) {
                success += 1;
            }
            // Capability-equivalent known-item metric (Phase 1.2): fragment dedup reports a shared
            // fragment once, under its first visible occurrence, so the query's source object may
            // hold the hit only as one of `also_in`. Count a hit if the source object contains the
            // hit's bytes (same rule as the standalone-Tantivy baseline). Outside the timed region.
            if resp.hits.iter().any(|h| &h.key == key || source_contains(key, &h.key, h.version, h.offset, h.len)) {
                success_occ += 1;
            }
            delivered += resp.delivered_bytes;
            let mut keys_seen = HashSet::new();
            let mut full = 0u64;
            let mut full_c = 0u64;
            for h in &resp.hits {
                if keys_seen.insert(h.key.clone()) {
                    if let Ok(o) = s.head(ns, &h.key, Selector::Version(h.version)) {
                        full += o.size;
                        full_c += s.stored_size(&o);
                    }
                }
            }
            full_object_bytes.push(full);
            full_object_stored.push(full_c);
        }
        *occ.borrow_mut() = success_occ;
        Ok((lat, success, delivered, io_bytes, (full_object_bytes, full_object_stored)))
    };
    let mut out = json!({"experiment": "search", "store": store_dir.display().to_string(), "ns": ns, "queries": queries.len(), "k": k,
        "index_update": upd, "index_update_s": update_s, "fragments": ix.fragments(), "ns_fragments": ix.namespace_fragments(ns),
        "occurrences": ix.occurrences(), "index_disk_bytes": ix.disk_bytes(), "cache_stats": ix.cache_stats(),
        "logical_bytes_all_versions": st.logical_bytes_all_versions, "unique_chunk_bytes": st.unique_chunk_bytes,
        "physical_bytes": st.physical_bytes, "peak_rss_kib": peak_rss_kib(),
        "index_amplification_vs_logical": ix.disk_bytes() as f64 / st.logical_bytes_all_versions.max(1) as f64});
    // Cold: evict store + index pages, reopen index, first queries.
    drop_cache_tree(&store_dir.join("seg"));
    drop_cache_tree(&ixdir);
    {
        let t = Instant::now();
        let ix2 = Index::open_or_create(&ixdir)?;
        let open_ms = t.elapsed().as_secs_f64() * 1e3;
        let mut lat = Vec::new();
        for (qt, _, _) in queries.iter().take(100) {
            let mut q = Query::new(ns, qt);
            q.k = k;
            let t = Instant::now();
            ix2.search(&s, &q)?;
            lat.push(t.elapsed().as_secs_f64() * 1e3);
        }
        out["cold"] = json!({"index_open_ms": open_ms, "first_query_ms": lat.first(), "first100": lat_summary(&lat)});
    }
    let _ = run(true, 0)?; // warm-up pass
    let stage_json = |st: [u64; 4], n: usize| json!({"index_us_mean": st[0] as f64 / n as f64, "resolve_us_mean": st[1] as f64 / n as f64,
        "fetch_us_mean": st[2] as f64 / n as f64, "engine_total_us_mean": st[3] as f64 / n as f64});
    let (lat_refs, succ_refs, _, _, _) = run(false, 0)?;
    let occ_refs = *occ.borrow();
    let stage_refs = stage_json(*stage.borrow(), lat_refs.len());
    let (lat_text, succ_text, deliv, io, (full, full_c)) = run(true, budget)?;
    let occ_text = *occ.borrow();
    let stage_text = stage_json(*stage.borrow(), lat_text.len());
    let full_sum: u64 = full.iter().sum();
    let full_c_sum: u64 = full_c.iter().sum();
    out["warm_refs_only"] = json!({"latency": lat_summary(&lat_refs), "known_item_success_at_k": succ_refs as f64 / queries.len() as f64,
        "known_item_success_at_k_occurrence": occ_refs as f64 / queries.len() as f64, "stages": stage_refs});
    out["warm_text_stages"] = stage_text;
    out["warm_with_text"] = json!({"latency": lat_summary(&lat_text), "budget_bytes": budget, "known_item_success_at_k": succ_text as f64 / queries.len() as f64,
        "known_item_success_at_k_occurrence": occ_text as f64 / queries.len() as f64,
        "delivered_bytes_total": deliv, "store_bytes_read_total": io, "full_hit_objects_bytes_total": full_sum,
        "full_hit_objects_compressed_bytes_total": full_c_sum,
        "transfer_reduction_vs_full_objects_uncompressed": 1.0 - io as f64 / full_sum.max(1) as f64,
        "transfer_reduction_vs_full_objects_compressed": 1.0 - io as f64 / full_c_sum.max(1) as f64,
        "delivered_reduction_vs_full_objects": 1.0 - deliv as f64 / full_sum.max(1) as f64});

    if let Some(cs) = concurrency {
        let levels: Vec<usize> = cs.split(',').filter_map(|x| x.trim().parse().ok()).filter(|&n| n > 0).collect();
        let mut sweep = serde_json::Map::new();
        let qs_arc = std::sync::Arc::new(queries.iter().map(|(q, _, _)| q.clone()).collect::<Vec<_>>());
        for c in levels {
            let per_thread = (queries.len() / c).max(4).min(200);
            let t0 = Instant::now();
            let mut hs = Vec::with_capacity(c);
            for tid in 0..c {
                let s = s.clone();
                let ix = ix.clone();
                let qs = qs_arc.clone();
                let ns_s = ns.to_string();
                hs.push(std::thread::spawn(move || {
                    let mut lats = Vec::with_capacity(per_thread);
                    for i in 0..per_thread {
                        let qt = &qs[(tid * 31 + i) % qs.len()];
                        let mut q = Query::new(&ns_s, qt);
                        q.k = k;
                        q.budget_bytes = budget;
                        let t = Instant::now();
                        let _ = ix.search(&s, &q).unwrap();
                        lats.push(t.elapsed().as_secs_f64() * 1e3);
                    }
                    lats
                }));
            }
            let mut all_lats = Vec::with_capacity(c * per_thread);
            for h in hs {
                all_lats.extend(h.join().unwrap());
            }
            let elapsed = t0.elapsed().as_secs_f64();
            let qps = all_lats.len() as f64 / elapsed;
            sweep.insert(
                format!("c{c}"),
                json!({
                    "threads": c,
                    "total_queries": all_lats.len(),
                    "elapsed_s": elapsed,
                    "qps": qps,
                    "peak_rss_kib": peak_rss_kib(),
                    "latency": lat_summary(&all_lats),
                }),
            );
        }
        out["concurrency"] = Value::Object(sweep);
    }

    if fts5 {
        out["fts5_baseline"] = fts5_baseline(&s, ns, &queries, k)?;
    }
    if standalone_tantivy {
        out["standalone_tantivy_baseline"] = standalone_tantivy_baseline(&s, ns, &queries, k)?;
    }
    out["env"] = env_info();
    Ok(out)
}

/// Standalone Tantivy baseline over the same fragments (stored text inside Tantivy doc store,
/// equivalent default tokenizer and BM25 ranking). Separates Tantivy's BMW gain from NMM's CAS +
/// fragment-dedup architecture.
fn standalone_tantivy_baseline(s: &Store, ns: &str, queries: &[(String, String, u64)], k: usize) -> Result<Value> {
    use tantivy::schema::{Schema, STORED, STRING, TEXT, Value as _};
    let dir = tempfile::tempdir()?;
    let mut sb = Schema::builder();
    let f_key = sb.add_text_field("key", STRING | STORED);
    let f_body = sb.add_text_field("body", TEXT | STORED);
    let idx = tantivy::Index::create_in_dir(dir.path(), sb.build())?;
    let t0 = Instant::now();
    let mut w: tantivy::IndexWriter = idx.writer(64 << 20)?;
    let objs = s.list(ns, "", Selector::Latest);
    let mut n = 0u64;
    for o in &objs {
        let mut data = Vec::with_capacity(o.size as usize);
        s.read_to(o, &mut data)?;
        if !nmm_index::fragment::looks_like_text(&data) {
            continue;
        }
        for fr in nmm_index::fragment::fragment(&data, Default::default()) {
            let txt = String::from_utf8_lossy(&data[fr.off as usize..(fr.off + fr.len as u64) as usize]);
            w.add_document(tantivy::doc!(f_key => o.key.as_str(), f_body => txt.as_ref()))?;
            n += 1;
        }
    }
    w.commit()?;
    w.wait_merging_threads()?;
    let build_s = t0.elapsed().as_secs_f64();
    let disk_bytes: u64 = walk(dir.path()).iter().filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len())).sum();
    let reader = idx.reader()?;
    let searcher = reader.searcher();
    let parser = tantivy::query::QueryParser::for_index(&idx, vec![f_body]);
    let mut lat = Vec::new();
    let mut success = 0;
    let mut success_occ = 0u64;
    let mut srcs: HashMap<String, String> = HashMap::new();
    for pass in 0..2 {
        for (qt, key, _) in queries {
            let (tq, _) = parser.parse_query_lenient(qt);
            let t = Instant::now();
            let top = searcher.search(&tq, &tantivy::collector::TopDocs::with_limit(k).order_by_score())?;
            let mut hit_key = false;
            let mut bodies = Vec::new();
            for (_, addr) in top {
                let d: tantivy::TantivyDocument = searcher.doc(addr)?;
                let body = d.get_first(f_body).and_then(|v| v.as_str()).map(str::to_owned);
                if d.get_first(f_key).and_then(|v| v.as_str()) == Some(key.as_str()) {
                    hit_key = true;
                }
                bodies.push(body);
            }
            if pass == 1 {
                lat.push(t.elapsed().as_secs_f64() * 1e3);
                if hit_key {
                    success += 1;
                }
                // capability-equivalent rule (see the NMM run): the source object contains the hit text
                let src = srcs.entry(key.clone()).or_insert_with(|| String::from_utf8_lossy(&s.get_bytes(ns, key, Selector::Latest).unwrap_or_default()).into_owned());
                if hit_key || bodies.iter().flatten().any(|b| !b.is_empty() && src.contains(b.as_str())) {
                    success_occ += 1;
                }
            }
        }
    }
    Ok(json!({
        "docs": n,
        "build_s": build_s,
        "disk_bytes": disk_bytes,
        "warm_with_text": {"latency": lat_summary(&lat), "known_item_success_at_k": success as f64 / queries.len() as f64,
            "known_item_success_at_k_occurrence": success_occ as f64 / queries.len() as f64},
        "note": "standalone Tantivy: latest versions only, no fragment dedup, text stored in Tantivy doc store",
    }))
}

/// SQLite FTS5 baselines over the same fragments:
/// 1) Default FTS5 (stores text inside FTS5 shadow tables),
/// 2) External-content FTS5 (`content='raw', content_rowid='id'` — postings-only FTS5 joined to backing table).
fn fts5_baseline(s: &Store, ns: &str, queries: &[(String, String, u64)], k: usize) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let dbp = dir.path().join("fts.db");
    let db = rusqlite::Connection::open(&dbp)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; CREATE VIRTUAL TABLE f USING fts5(key UNINDEXED, off UNINDEXED, body);")?;
    let t = Instant::now();
    let objs = s.list(ns, "", Selector::Latest);
    let mut n = 0u64;
    let mut rows_cache: Vec<(String, i64, String)> = Vec::new();
    {
        let tx = db.unchecked_transaction()?;
        {
            let mut ins = tx.prepare("INSERT INTO f(key, off, body) VALUES (?1, ?2, ?3)")?;
            for o in &objs {
                let mut data = Vec::with_capacity(o.size as usize);
                s.read_to(o, &mut data)?;
                if !nmm_index::fragment::looks_like_text(&data) {
                    continue;
                }
                for fr in nmm_index::fragment::fragment(&data, Default::default()) {
                    let txt = String::from_utf8_lossy(&data[fr.off as usize..(fr.off + fr.len as u64) as usize]).into_owned();
                    ins.execute(rusqlite::params![o.key, fr.off as i64, &txt])?;
                    rows_cache.push((o.key.clone(), fr.off as i64, txt));
                    n += 1;
                }
            }
        }
        tx.commit()?;
    }
    db.execute_batch("INSERT INTO f(f) VALUES('optimize'); PRAGMA wal_checkpoint(TRUNCATE);")?;
    let build_s = t.elapsed().as_secs_f64();
    let size = std::fs::metadata(&dbp)?.len();
    let mut stmt = db.prepare("SELECT key, off, body FROM f WHERE f MATCH ?1 ORDER BY bm25(f) LIMIT ?2")?;
    let mut lat = Vec::new();
    let mut success = 0;
    for pass in 0..2 {
        for (qt, key, _) in queries {
            let fq = qt.split_whitespace().map(|w| format!("\"{}\"", w.replace('"', ""))).collect::<Vec<_>>().join(" OR ");
            let t = Instant::now();
            let rows: Vec<(String, i64, String)> = stmt.query_map(rusqlite::params![fq, k as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
            if pass == 1 {
                lat.push(t.elapsed().as_secs_f64() * 1e3);
                if rows.iter().any(|r| &r.0 == key) {
                    success += 1;
                }
            }
        }
    }

    // External-content FTS5 baseline (`content='raw', content_rowid='id'`)
    let dbp_ext = dir.path().join("fts_ext.db");
    let db_ext = rusqlite::Connection::open(&dbp_ext)?;
    db_ext.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
         CREATE TABLE raw(id INTEGER PRIMARY KEY, key TEXT, off INTEGER, body TEXT);
         CREATE VIRTUAL TABLE fe USING fts5(body, content='raw', content_rowid='id');",
    )?;
    let t_ext = Instant::now();
    {
        let tx = db_ext.unchecked_transaction()?;
        {
            let mut ins_raw = tx.prepare("INSERT INTO raw(key, off, body) VALUES (?1, ?2, ?3)")?;
            let mut ins_fts = tx.prepare("INSERT INTO fe(rowid, body) VALUES (?1, ?2)")?;
            for (idx, (key, off, txt)) in rows_cache.iter().enumerate() {
                let id = (idx + 1) as i64;
                ins_raw.execute(rusqlite::params![key, off, txt])?;
                ins_fts.execute(rusqlite::params![id, txt])?;
            }
        }
        tx.commit()?;
    }
    db_ext.execute_batch("INSERT INTO fe(fe) VALUES('optimize'); PRAGMA wal_checkpoint(TRUNCATE);")?;
    let build_ext_s = t_ext.elapsed().as_secs_f64();
    let size_ext = std::fs::metadata(&dbp_ext)?.len();
    let mut stmt_ext = db_ext.prepare(
        "SELECT r.key, r.off, r.body FROM fe JOIN raw r ON r.id = fe.rowid WHERE fe MATCH ?1 ORDER BY bm25(fe) LIMIT ?2",
    )?;
    let mut lat_ext = Vec::new();
    let mut success_ext = 0;
    for pass in 0..2 {
        for (qt, key, _) in queries {
            let fq = qt.split_whitespace().map(|w| format!("\"{}\"", w.replace('"', ""))).collect::<Vec<_>>().join(" OR ");
            let t = Instant::now();
            let rows: Vec<(String, i64, String)> = stmt_ext.query_map(rusqlite::params![fq, k as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
            if pass == 1 {
                lat_ext.push(t.elapsed().as_secs_f64() * 1e3);
                if rows.iter().any(|r| &r.0 == key) {
                    success_ext += 1;
                }
            }
        }
    }

    Ok(json!({
        "rows": n,
        "default_fts5": {
            "build_s": build_s,
            "db_bytes": size,
            "warm_with_text": {"latency": lat_summary(&lat), "known_item_success_at_k": success as f64 / queries.len() as f64},
        },
        "external_content_fts5": {
            "build_s": build_ext_s,
            "db_bytes": size_ext,
            "warm_with_text": {"latency": lat_summary(&lat_ext), "known_item_success_at_k": success_ext as f64 / queries.len() as f64},
        },
        "note": "latest versions only; OR-of-terms bm25 like NMM's default; external-content joins raw table on rowid",
    }))
}

// ------------------------------------------------------------------------------------ longmemeval

fn longmemeval(data: &Path, store_dir: &Path, limit: Option<usize>, budgets: &str) -> Result<Value> {
    let budgets: Vec<usize> = budgets.split(',').map(|b| b.trim().parse()).collect::<std::result::Result<_, _>>()?;
    let t = Instant::now();
    let raw: Vec<Value> = serde_json::from_slice(&std::fs::read(data)?)?;
    let parse_s = t.elapsed().as_secs_f64();
    let qs: Vec<&Value> = raw.iter().take(limit.unwrap_or(usize::MAX)).collect();
    let fresh = !store_dir.exists();
    if fresh {
        Store::init_local(store_dir, StoreConfig { chunk: ChunkParams { min: 4096, avg: 16384, max: 65536 }, ..Default::default() })?;
    }
    let s = Store::open_local_writer(store_dir)?;
    // Session text layout (exact byte offsets of each turn are recorded for evidence scoring).
    struct Sess {
        key: String,
        evidence: Vec<(u64, u64)>,
        bytes: u64,
    }
    let mut per_q: Vec<(String, String, Vec<String>, Vec<Sess>, bool)> = Vec::new(); // (ns, question, answer_session_ids, sessions, abstention)
    let mut logical = 0u64;
    let t = Instant::now();
    let mut tx = s.begin()?;
    for (qi, q) in qs.iter().enumerate() {
        let ns = format!("lme-{qi:03}");
        let qid = q["question_id"].as_str().unwrap_or("");
        let abst = qid.ends_with("_abs");
        let sids: Vec<String> = q["haystack_session_ids"].as_array().map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
        let dates = q["haystack_dates"].as_array().cloned().unwrap_or_default();
        let sessions = q["haystack_sessions"].as_array().cloned().unwrap_or_default();
        let mut ss = Vec::new();
        for (si, sess) in sessions.iter().enumerate() {
            let sid = sids.get(si).cloned().unwrap_or_else(|| format!("s{si}"));
            let mut text = format!("Session date: {}\n", dates.get(si).and_then(|d| d.as_str()).unwrap_or(""));
            let mut ev = Vec::new();
            for turn in sess.as_array().cloned().unwrap_or_default() {
                let start = text.len() as u64;
                text.push_str(&format!("{}: {}\n", turn["role"].as_str().unwrap_or(""), turn["content"].as_str().unwrap_or("")));
                if turn["has_answer"].as_bool() == Some(true) {
                    ev.push((start, text.len() as u64));
                }
            }
            let key = format!("s/{}", sid.replace(['/', '\\'], "_"));
            if fresh {
                tx.put_bytes(&ns, &key, text.as_bytes(), vec![])?;
            }
            logical += text.len() as u64;
            ss.push(Sess { key, evidence: ev, bytes: text.len() as u64 });
        }
        let ans: Vec<String> = q["answer_session_ids"].as_array().map(|a| a.iter().map(|x| format!("s/{}", x.as_str().unwrap_or("").replace(['/', '\\'], "_"))).collect()).unwrap_or_default();
        per_q.push((ns, q["question"].as_str().unwrap_or("").to_string(), ans, ss, abst));
    }
    tx.commit()?;
    let ingest_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let ix = Index::open_or_create(&crate::index_dir(store_dir))?;
    let upd = ix.update(&s)?;
    let index_s = t.elapsed().as_secs_f64();
    let st = s.stats()?;

    // Baseline 1: BM25 over whole sessions (one Tantivy document per session, per question).
    // Baseline 2: BM25 over the exact same fragments as NMM (standalone Tantivy, no CAS/dedup).
    let bdir = tempfile::tempdir()?;
    let fdir = tempfile::tempdir()?;
    let (b_index, b_ns, b_key, b_body, f_index, f_ns, f_key, f_off, f_len, f_body) = {
        use tantivy::schema::{Schema, STORED, STRING, TEXT};
        let mut sb = Schema::builder();
        let f_ns = sb.add_text_field("ns", STRING);
        let f_key = sb.add_text_field("key", STRING | STORED);
        let f_body = sb.add_text_field("body", TEXT);
        let idx = tantivy::Index::create_in_dir(bdir.path(), sb.build())?;
        let mut w: tantivy::IndexWriter = idx.writer(256 << 20)?;

        let mut fsb = Schema::builder();
        let ff_ns = fsb.add_text_field("ns", STRING);
        let ff_key = fsb.add_text_field("key", STRING | STORED);
        let ff_off = fsb.add_u64_field("off", STORED);
        let ff_len = fsb.add_u64_field("len", STORED);
        let ff_body = fsb.add_text_field("body", TEXT);
        let fidx = tantivy::Index::create_in_dir(fdir.path(), fsb.build())?;
        let mut fw: tantivy::IndexWriter = fidx.writer(256 << 20)?;

        for (ns, _, _, ss, _) in &per_q {
            for sess in ss {
                let o = s.head(ns, &sess.key, Selector::Latest)?;
                let mut b = Vec::new();
                s.read_to(&o, &mut b)?;
                w.add_document(tantivy::doc!(f_ns => ns.as_str(), f_key => sess.key.as_str(), f_body => String::from_utf8_lossy(&b).into_owned()))?;
                for fr in nmm_index::fragment::fragment(&b, Default::default()) {
                    let slice = &b[fr.off as usize..(fr.off + fr.len as u64) as usize];
                    fw.add_document(tantivy::doc!(
                        ff_ns => ns.as_str(),
                        ff_key => sess.key.as_str(),
                        ff_off => fr.off,
                        ff_len => fr.len as u64,
                        ff_body => String::from_utf8_lossy(slice).into_owned()
                    ))?;
                }
            }
        }
        w.commit()?;
        fw.commit()?;
        (idx, f_ns, f_key, f_body, fidx, ff_ns, ff_key, ff_off, ff_len, ff_body)
    };
    let b_reader = b_index.reader()?;
    let b_searcher = b_reader.searcher();
    let b_parser = tantivy::query::QueryParser::for_index(&b_index, vec![b_body]);

    let f_reader = f_index.reader()?;
    let f_searcher = f_reader.searcher();
    let f_parser = tantivy::query::QueryParser::for_index(&f_index, vec![f_body]);

    let ks = [1usize, 3, 5, 10];
    let mut nmm_any = vec![0f64; ks.len()];
    let mut nmm_all = vec![0f64; ks.len()];
    let mut fbase_any = vec![0f64; ks.len()];
    let mut fbase_all = vec![0f64; ks.len()];
    let mut base_any = vec![0f64; ks.len()];
    let mut base_all = vec![0f64; ks.len()];
    let mut cov_nmm = vec![0f64; budgets.len()];
    let mut cov_fbase = vec![0f64; budgets.len()];
    let mut cov_base = vec![0f64; budgets.len()];
    let mut tok_nmm = vec![0f64; budgets.len()];
    let mut tok_fbase = vec![0f64; budgets.len()];
    let mut tok_base = vec![0f64; budgets.len()];
    let mut haystack_tokens = 0f64;
    let mut nmm_lat = Vec::new();
    let mut fbase_lat = Vec::new();
    let mut base_lat = Vec::new();
    let mut evaluated = 0usize;
    let mut cov_n = 0usize;
    let mut citation_checked = 0u64;
    let mut citation_exact = 0u64;
    for (ns, question, ans, ss, abst) in &per_q {
        if *abst || ans.is_empty() {
            continue;
        }
        evaluated += 1;
        haystack_tokens += ss.iter().map(|x| x.bytes).sum::<u64>() as f64 / 4.0;
        // NMM: fragment ranking → session ranking by first appearance.
        let mut q = Query::new(ns, question);
        q.k = 200;
        q.fetch = false;
        let t = Instant::now();
        let r = ix.search(&s, &q)?;
        nmm_lat.push(t.elapsed().as_secs_f64() * 1e3);
        let mut ranked: Vec<String> = Vec::new();
        for h in &r.hits {
            if !ranked.contains(&h.key) {
                ranked.push(h.key.clone());
            }
        }
        // Citation correctness check on fetched hits (2000-token budget).
        {
            let mut cq = Query::new(ns, question);
            cq.k = 20;
            cq.fetch = true;
            cq.budget_bytes = 2000 * 4;
            let cr = ix.search(&s, &cq)?;
            let mut obj_cache: HashMap<String, Vec<u8>> = HashMap::new();
            for h in &cr.hits {
                if let Some(txt) = &h.text {
                    citation_checked += 1;
                    let full = match obj_cache.get(&h.key) {
                        Some(v) => v,
                        None => {
                            let o = s.head(ns, &h.key, Selector::Version(h.version))?;
                            let mut b = Vec::with_capacity(o.size as usize);
                            s.read_to(&o, &mut b)?;
                            obj_cache.entry(h.key.clone()).or_insert(b)
                        }
                    };
                    let a = h.offset as usize;
                    let b = (h.offset + h.len as u64) as usize;
                    if b <= full.len() && txt.as_bytes() == &full[a..b] {
                        citation_exact += 1;
                    }
                }
            }
        }
        // Baseline 2: standalone fragment-level BM25.
        let (ftq, _) = f_parser.parse_query_lenient(question);
        let fnsq = tantivy::query::TermQuery::new(tantivy::Term::from_field_text(f_ns, ns), tantivy::schema::IndexRecordOption::Basic);
        let fbq = tantivy::query::BooleanQuery::new(vec![(tantivy::query::Occur::Must, ftq), (tantivy::query::Occur::Must, Box::new(fnsq))]);
        let t = Instant::now();
        let ftop = f_searcher.search(&fbq, &tantivy::collector::TopDocs::with_limit(200).order_by_score())?;
        fbase_lat.push(t.elapsed().as_secs_f64() * 1e3);
        let mut fhits: Vec<(String, u64, u64)> = Vec::with_capacity(ftop.len());
        let mut franked: Vec<String> = Vec::new();
        for (_, a) in ftop {
            use tantivy::schema::Value as _;
            let d: tantivy::TantivyDocument = f_searcher.doc(a)?;
            let k = d.get_first(f_key).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let off = d.get_first(f_off).and_then(|v| v.as_u64()).unwrap_or(0);
            let len = d.get_first(f_len).and_then(|v| v.as_u64()).unwrap_or(0);
            if !franked.contains(&k) {
                franked.push(k.clone());
            }
            fhits.push((k, off, len));
        }
        // Baseline 1: session documents.
        let (tq, _) = b_parser.parse_query_lenient(question);
        let nsq = tantivy::query::TermQuery::new(tantivy::Term::from_field_text(b_ns, ns), tantivy::schema::IndexRecordOption::Basic);
        let bq = tantivy::query::BooleanQuery::new(vec![(tantivy::query::Occur::Must, tq), (tantivy::query::Occur::Must, Box::new(nsq))]);
        let t = Instant::now();
        let top = b_searcher.search(&bq, &tantivy::collector::TopDocs::with_limit(50).order_by_score())?;
        base_lat.push(t.elapsed().as_secs_f64() * 1e3);
        let mut branked: Vec<String> = Vec::new();
        for (_, a) in top {
            use tantivy::schema::Value as _;
            let d: tantivy::TantivyDocument = b_searcher.doc(a)?;
            if let Some(k) = d.get_first(b_key).and_then(|v| v.as_str()) {
                branked.push(k.to_string());
            }
        }
        for (i, &k) in ks.iter().enumerate() {
            let hit = |rk: &[String]| -> (f64, f64) {
                let top: HashSet<&String> = rk.iter().take(k).collect();
                let n = ans.iter().filter(|a| top.contains(a)).count();
                ((n > 0) as u8 as f64, (n == ans.len()) as u8 as f64)
            };
            let (a, b) = hit(&ranked);
            nmm_any[i] += a;
            nmm_all[i] += b;
            let (a, b) = hit(&franked);
            fbase_any[i] += a;
            fbase_all[i] += b;
            let (a, b) = hit(&branked);
            base_any[i] += a;
            base_all[i] += b;
        }
        // Evidence coverage under a token budget: fraction of evidence-turn bytes delivered.
        let evidence: HashMap<&str, &Vec<(u64, u64)>> = ss.iter().filter(|x| !x.evidence.is_empty()).map(|x| (x.key.as_str(), &x.evidence)).collect();
        let ev_total: u64 = evidence.values().flat_map(|v| v.iter()).map(|(a, b)| b - a).sum();
        if ev_total == 0 {
            continue;
        }
        cov_n += 1;
        for (bi, &bt) in budgets.iter().enumerate() {
            let bb = bt * 4;
            let mut q = Query::new(ns, question);
            q.k = 1000;
            q.fetch = false;
            q.budget_bytes = bb;
            let r = ix.search(&s, &q)?;
            let mut covered = 0u64;
            for h in &r.hits {
                if let Some(ev) = evidence.get(h.key.as_str()) {
                    let (a0, a1) = (h.offset, h.offset + h.len as u64);
                    for (e0, e1) in ev.iter() {
                        covered += a1.min(*e1).saturating_sub(a0.max(*e0));
                    }
                }
            }
            cov_nmm[bi] += covered as f64 / ev_total as f64;
            tok_nmm[bi] += r.delivered_bytes as f64 / 4.0;

            // Baseline 2: standalone fragment BM25 under the same byte budget.
            let mut fcov = 0u64;
            let mut fused = 0u64;
            for (fk, foff, flen) in &fhits {
                if fused + *flen > bb as u64 && fused > 0 {
                    break;
                }
                fused += *flen;
                if let Some(ev) = evidence.get(fk.as_str()) {
                    let (a0, a1) = (*foff, *foff + *flen);
                    for (e0, e1) in ev.iter() {
                        fcov += a1.min(*e1).saturating_sub(a0.max(*e0));
                    }
                }
            }
            cov_fbase[bi] += fcov as f64 / ev_total as f64;
            tok_fbase[bi] += fused as f64 / 4.0;

            // Baseline 1: whole sessions in rank order, the last one truncated to fit the budget.
            let mut left = bb as u64;
            let mut bcov = 0u64;
            let mut used = 0u64;
            for k in &branked {
                if left == 0 {
                    break;
                }
                let sess = ss.iter().find(|x| &x.key == k).unwrap();
                let take = sess.bytes.min(left);
                if let Some(ev) = evidence.get(k.as_str()) {
                    for (e0, e1) in ev.iter() {
                        bcov += take.min(*e1).saturating_sub(*e0);
                    }
                }
                left -= take;
                used += take;
            }
            cov_base[bi] += bcov as f64 / ev_total as f64;
            tok_base[bi] += used as f64 / 4.0;
        }
    }
    let n = evaluated.max(1) as f64;
    let cn = cov_n.max(1) as f64;
    let recall = |v: &[f64]| -> Value { ks.iter().zip(v).map(|(k, x)| (format!("@{k}"), json!(x / n))).collect::<serde_json::Map<_, _>>().into() };
    let cov = |v: &[f64], t: &[f64]| -> Value {
        budgets.iter().enumerate().map(|(i, b)| (format!("{b}_tokens"), json!({"evidence_coverage": v[i] / cn, "mean_tokens_delivered": t[i] / cn}))).collect::<serde_json::Map<_, _>>().into()
    };
    Ok(json!({
        "experiment": "longmemeval", "data": data.display().to_string(), "questions": qs.len(), "evaluated_non_abstention": evaluated,
        "parse_s": parse_s, "ingest_s": ingest_s, "index_s": index_s, "index_update": upd,
        "logical_bytes": logical, "store": {"physical_bytes": st.physical_bytes, "total_ratio": st.total_ratio, "dedup_ratio": st.dedup_ratio, "compression_ratio": st.compression_ratio},
        "index_disk_bytes": ix.disk_bytes(), "fragments": ix.fragments(), "occurrences": ix.occurrences(),
        "mean_haystack_tokens": haystack_tokens / n,
        "citation_check": {
            "checked_hits": citation_checked,
            "exact_byte_matches": citation_exact,
            "mismatches": citation_checked.saturating_sub(citation_exact),
            "exact_rate": if citation_checked > 0 { citation_exact as f64 / citation_checked as f64 } else { 1.0 },
        },
        "session_recall": {
            "nmm_fragments_bm25": {"recall_any": recall(&nmm_any), "recall_all": recall(&nmm_all), "latency": lat_summary(&nmm_lat)},
            "baseline_fragment_bm25": {"recall_any": recall(&fbase_any), "recall_all": recall(&fbase_all), "latency": lat_summary(&fbase_lat)},
            "baseline_session_bm25": {"recall_any": recall(&base_any), "recall_all": recall(&base_all), "latency": lat_summary(&base_lat)},
        },
        "context_budget": {
            "questions_with_turn_evidence": cov_n,
            "nmm_fragments": cov(&cov_nmm, &tok_nmm),
            "baseline_fragments": cov(&cov_fbase, &tok_fbase),
            "baseline_sessions_truncated": cov(&cov_base, &tok_base),
        },
        "env": env_info(),
    }))
}
