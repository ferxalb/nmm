//! `nmm` — single native executable for the NMM storage and retrieval engine.

mod bench;
mod serve;

use clap::{Parser, Subcommand};
use nmm_core::chunker::ChunkParams;
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_index::{Index, Query};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(name = "nmm", version, about = "Agent-native storage and retrieval engine")]
struct Cli {
    /// Store directory (or set NMM_STORE).
    #[arg(long, global = true, env = "NMM_STORE", default_value = ".nmm")]
    store: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new store.
    Init {
        #[arg(long, default_value_t = 65536)]
        chunk_avg: u32,
        #[arg(long, default_value_t = 3)]
        zstd_level: i32,
        /// Disable the entropy probe that skips compression of high-entropy chunks.
        #[arg(long)]
        no_entropy_probe: bool,
    },
    /// Store files or directories (recursively) as new object versions, in one atomic commit.
    Put {
        ns: String,
        /// Files/directories, or `-` for stdin (requires --key).
        paths: Vec<PathBuf>,
        /// Key for a single file or stdin.
        #[arg(long)]
        key: Option<String>,
        /// Prefix prepended to keys derived from paths.
        #[arg(long, default_value = "")]
        prefix: String,
        /// Skip updating the search index after commit.
        #[arg(long)]
        no_index: bool,
        #[arg(long)]
        json: bool,
    },
    /// Set a namespace storage policy (chunk size, zstd level, grouped frames). Affects future writes only.
    Policy {
        ns: String,
        #[arg(long)]
        chunk_avg: Option<u32>,
        #[arg(long)]
        zstd_level: Option<i32>,
        /// Compress runs of new chunks of one key directory together (e.g. 4194304). 0 disables.
        #[arg(long)]
        group_bytes: Option<u32>,
    },
    /// Write a catalog checkpoint so that opening the store needs one read instead of two per segment.
    Checkpoint,
    /// Delete orphaned segments older than the grace period, plus superseded manifests/checkpoints.
    Gc {
        /// Orphan grace period in seconds (must exceed the writer lease of 600 s plus clock skew).
        #[arg(long, default_value_t = 1800)]
        grace_secs: u64,
        #[arg(long, default_value_t = 16)]
        keep_manifests: usize,
        #[arg(long)]
        dry_run: bool,
        /// Most segments plus manifests deleted in this call (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        max_deletes: usize,
    },
    /// Retention-aware version compaction and safe segment consolidation (preserves named snapshots and active pins).
    Compact {
        /// Keep at least the latest N versions per key (0 = keep all versions).
        #[arg(long, default_value_t = 1)]
        keep_versions: usize,
        /// Drop tombstones for deleted keys not referenced by any snapshot or pin.
        #[arg(long)]
        prune_deleted: bool,
        /// Conditional compaction threshold: skip dense data-only segments with dead fraction below this value.
        #[arg(long, default_value_t = 0.25)]
        min_sparsity: f64,
        #[arg(long)]
        dry_run: bool,
    },
    /// Read an object (full or byte range) to stdout or a file.
    Get {
        ns: String,
        key: String,
        #[command(flatten)]
        sel: SelArgs,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Byte range `start-end` (end exclusive).
        #[arg(long)]
        range: Option<String>,
    },
    /// Delete an object (tombstone; history and snapshots keep older versions).
    Rm { ns: String, keys: Vec<String> },
    /// List objects (metadata/temporal listing).
    Ls {
        ns: Option<String>,
        #[arg(long, default_value = "")]
        prefix: String,
        #[command(flatten)]
        sel: SelArgs,
        /// Show every version.
        #[arg(long)]
        versions: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a named O(1) snapshot of the current state.
    Snapshot { name: String },
    /// Search a namespace (BM25 lexical, or --exact literal), delivering fragments within a budget.
    Search {
        ns: String,
        query: String,
        #[arg(short, default_value_t = 10)]
        k: usize,
        /// Maximum bytes of text to deliver.
        #[arg(long)]
        budget_bytes: Option<usize>,
        /// Maximum tokens to deliver (estimated as bytes/4).
        #[arg(long)]
        budget_tokens: Option<usize>,
        #[arg(long)]
        exact: bool,
        /// Brute-force scan instead of the index (exact only; baseline).
        #[arg(long)]
        scan: bool,
        #[arg(long)]
        prefix: Option<String>,
        #[command(flatten)]
        sel: SelArgs,
        /// Only versions written at/after this unix-ms time.
        #[arg(long)]
        since_ms: Option<u64>,
        #[arg(long)]
        until_ms: Option<u64>,
        /// Maximum hits returned per key (opt-in diversity across documents/sessions).
        #[arg(long)]
        max_per_key: Option<usize>,
        /// References only, no text.
        #[arg(long)]
        refs_only: bool,
        /// Do not catch the index up before searching (report staleness instead).
        #[arg(long)]
        no_refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Update (or rebuild) the derived search index.
    Index {
        #[arg(long)]
        rebuild: bool,
    },
    /// Verify integrity: segment footers, every frame's content hash, object roots, orphans.
    Verify {
        /// Footers and object invariants only (skip decoding every frame).
        #[arg(long)]
        shallow: bool,
        #[arg(long)]
        json: bool,
    },
    /// Storage statistics (logical vs physical, dedup, compression, overhead).
    Stats {
        #[arg(long)]
        json: bool,
    },
    /// Benchmarks and dataset generation (see docs/EXPERIMENTS.md).
    Bench {
        #[command(subcommand)]
        cmd: bench::BenchCmd,
    },
    /// HTTP server (health, metrics, objects, search) with group commit and graceful shutdown.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7700")]
        listen: String,
        #[arg(long, default_value_t = 8)]
        threads: usize,
        /// Max request body bytes.
        #[arg(long, default_value_t = 1 << 30)]
        max_body: u64,
        /// Max requests waiting for a worker; beyond it requests get 503 at once.
        #[arg(long, default_value_t = 256)]
        queue_depth: usize,
        /// Requests that waited longer than this for a worker get 503 without being executed.
        #[arg(long, default_value_t = 5000)]
        deadline_ms: u64,
        /// Connections served at once; beyond it a connection gets 503 + Retry-After and is closed (0 = unlimited).
        #[arg(long, default_value_t = 1024)]
        max_connections: usize,
        /// Bound on each socket read or write: idle keep-alive connections, stalled bodies and
        /// clients that stop reading are closed after it (0 = unbounded).
        #[arg(long, default_value_t = 30000)]
        io_timeout_ms: u64,
        /// Longest a PUT/DELETE waits for its group commit before answering 500 (outcome indeterminate).
        #[arg(long, default_value_t = 60000)]
        write_timeout_ms: u64,
        /// Seconds between maintenance runs (reconcile, merge, checkpoint, GC, footprint); 0 disables.
        #[arg(long, default_value_t = 10)]
        maintenance_secs: u64,
        /// Most segment bytes one merge step plans (bounds each step's work and disk reservation).
        #[arg(long, default_value_t = 64 << 20)]
        merge_max_input_bytes: u64,
        /// Orphan grace period for maintenance GC, in seconds (must exceed the 600 s writer lease plus clock skew).
        #[arg(long, default_value_t = 1800)]
        gc_grace_secs: u64,
        /// Superseded manifests kept for readers of older states.
        #[arg(long, default_value_t = 16)]
        keep_manifests: usize,
        /// Most objects one maintenance GC run deletes (0 = unlimited).
        #[arg(long, default_value_t = 1000)]
        gc_max_deletes: usize,
        /// Write a catalog checkpoint once this many manifest segments are not covered by the newest one (0 = never).
        #[arg(long, default_value_t = 256)]
        checkpoint_every: u64,
        /// Also run a merge step after this many commits (0 = only in timed runs); prepared off the writer thread.
        #[arg(long, default_value_t = 32)]
        merge_every_commits: u64,
        /// Refuse writes with 507 while the store's filesystem has less free space than this.
        #[arg(long, default_value_t = 256 << 20)]
        min_free_bytes: u64,
        /// Refuse writes with 507 once the store's measured footprint would exceed this (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        max_store_bytes: u64,
    },
    /// Merge runs of adjacent small segments into larger ones (bounded; keeps manifests small).
    Merge {
        /// Segments smaller than this are candidates.
        #[arg(long, default_value_t = 8 << 20)]
        small_bytes: u64,
        #[arg(long, default_value_t = 8)]
        fanout: usize,
        /// Most input bytes merged in this call.
        #[arg(long, default_value_t = 256 << 20)]
        max_input_bytes: u64,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(clap::Args, Clone, Default)]
pub struct SelArgs {
    #[arg(long)]
    version: Option<u64>,
    #[arg(long)]
    snapshot: Option<String>,
    #[arg(long)]
    as_of_seq: Option<u64>,
    /// Unix milliseconds.
    #[arg(long)]
    as_of_time: Option<u64>,
}

impl SelArgs {
    fn resolve(&self, s: &Store) -> anyhow_lite::Result<Selector> {
        Ok(if let Some(v) = self.version {
            Selector::Version(v)
        } else if let Some(n) = &self.snapshot {
            Selector::AsOfSeq(s.snapshot_seq(n).ok_or_else(|| anyhow_lite::msg(format!("no snapshot {n:?}")))?)
        } else if let Some(q) = self.as_of_seq {
            Selector::AsOfSeq(q)
        } else if let Some(t) = self.as_of_time {
            Selector::AsOfTime(t)
        } else {
            Selector::Latest
        })
    }
}

/// Minimal error plumbing for the binary (no extra dependency).
pub mod anyhow_lite {
    pub type Error = Box<dyn std::error::Error + Send + Sync>;
    pub type Result<T> = std::result::Result<T, Error>;
    pub fn msg(s: String) -> Error {
        s.into()
    }
}
use anyhow_lite::Result;

pub fn index_dir(store: &Path) -> PathBuf {
    store.join("index")
}

fn main() {
    // Behave like a normal Unix tool when stdout is closed early (`nmm ls | head`).
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("nmm: error: {e}");
        std::process::exit(1);
    }
}

fn human(n: u64) -> String {
    let u = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < u.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.2} {}", u[i]) }
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(root)?;
    if md.file_type().is_symlink() {
        return Ok(()); // never follow symlinks (no escaping the requested tree)
    }
    if md.is_file() {
        out.push(root.to_owned());
    } else if md.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(root)?.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            collect_files(&p, out)?;
        }
    }
    Ok(())
}

fn update_index(store_dir: &Path, s: &Store) -> Result<nmm_index::UpdateStats> {
    let ix = Index::open_or_create(&index_dir(store_dir))?;
    Ok(ix.update(s)?)
}

fn run(cli: Cli) -> Result<()> {
    let sd = cli.store.clone();
    match cli.cmd {
        Cmd::Init { chunk_avg, zstd_level, no_entropy_probe } => {
            let cfg = StoreConfig {
                chunk: ChunkParams { min: (chunk_avg / 4).max(64), avg: chunk_avg, max: chunk_avg * 4 },
                zstd_level,
                entropy_probe: !no_entropy_probe,
                ..Default::default()
            };
            Store::init_local(&sd, cfg)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // The config holds the tenant key.
                std::fs::set_permissions(sd.join(nmm_core::store::CONFIG_KEY), std::fs::Permissions::from_mode(0o600))?;
            }
            println!("initialized nmm store at {}", sd.display());
        }
        Cmd::Checkpoint => {
            let s = Store::open_local(&sd)?;
            println!("checkpoint written for manifest seq {}", s.checkpoint()?);
        }
        Cmd::Gc { grace_secs, keep_manifests, dry_run, max_deletes } => {
            let s = Store::open_local(&sd)?;
            let r = s.gc(&nmm_core::GcOptions { grace: std::time::Duration::from_secs(grace_secs), keep_manifests, keep_checkpoints: 2, dry_run, max_deletes })?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Compact { keep_versions, prune_deleted, min_sparsity, dry_run } => {
            let s = Store::open_local_writer(&sd)?;
            let r = s.compact(&nmm_core::CompactOptions {
                keep_versions: if keep_versions == 0 { None } else { Some(keep_versions) },
                keep_since_ms: None,
                prune_deleted,
                min_sparsity,
                dry_run,
            })?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Policy { ns, chunk_avg, zstd_level, group_bytes } => {
            let _lock = Store::open_local_writer(&sd)?; // exclusive: no concurrent writer while the policy changes
            let chunk = chunk_avg.map(|a| nmm_core::chunker::ChunkParams { min: a / 4, avg: a, max: a * 4 });
            if let Some(c) = &chunk { c.validate()?; }
            Store::set_policy(&sd, &ns, nmm_core::NsPolicy { chunk, zstd_level, group_bytes })?;
            println!("policy for namespace '{ns}' set; applies to new writes");
        }
        Cmd::Put { ns, paths, key, prefix, no_index, json } => {
            let s = Store::open_local_writer(&sd)?;
            let t0 = Instant::now();
            let mut tx = s.begin()?;
            let mut results = Vec::new();
            let (mut logical, mut new_bytes, mut stored) = (0u64, 0u64, 0u64);
            if paths.len() == 1 && paths[0].as_os_str() == "-" {
                let k = key.ok_or_else(|| anyhow_lite::msg("stdin requires --key".into()))?;
                let st = tx.put(&ns, &k, &mut std::io::stdin().lock(), vec![])?;
                logical += st.size;
                new_bytes += st.new_bytes;
                stored += st.stored_bytes;
                results.push((k, st));
            } else {
                let mut plan: Vec<(String, PathBuf)> = Vec::new();
                for p in &paths {
                    let mut files = Vec::new();
                    collect_files(p, &mut files)?;
                    let single = files.len() == 1 && p.is_file();
                    for f in files {
                        let k = if single && key.is_some() {
                            key.clone().unwrap()
                        } else {
                            let rel = if single { Path::new(f.file_name().unwrap()).to_owned() } else { f.strip_prefix(p).unwrap().to_owned() };
                            let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                            format!("{prefix}{}", rel.join("/"))
                        };
                        match nmm_core::keys::validate_key(&k) {
                            Ok(()) => plan.push((k, f)),
                            Err(nmm_core::Error::Invalid(m)) => eprintln!("skipping {}: {m}", f.display()),
                            Err(e) => return Err(e.into()),
                        }
                    }
                }
                // Cross-object pipeline: files are read, chunked, hashed and compressed on all cores in 64 MiB windows.
                let stats = tx.put_files(&ns, &plan, 64 << 20)?;
                for ((k, _), st) in plan.into_iter().zip(stats) {
                    logical += st.size;
                    new_bytes += st.new_bytes;
                    stored += st.stored_bytes;
                    results.push((k, st));
                }
            }
            let c = tx.commit()?;
            let el = t0.elapsed().as_secs_f64();
            let ix = if no_index { None } else { Some(update_index(&sd, &s)?) };
            if json {
                println!("{}", serde_json::json!({"commit": c, "objects": results.iter().map(|(k, st)| serde_json::json!({"key": k, "put": st})).collect::<Vec<_>>(),
                    "logical_bytes": logical, "new_bytes": new_bytes, "stored_bytes": stored, "elapsed_s": el, "index": ix}));
            } else {
                println!("committed seq {} — {} objects, {} logical, {} new after dedup, {} stored ({:.1} MB/s)",
                    c.seq, results.len(), human(logical), human(new_bytes), human(stored), logical as f64 / el / 1e6);
                if let Some(ix) = ix {
                    println!("index: {} versions, {} new fragments in {} ms", ix.versions_indexed, ix.fragments_new, ix.elapsed_ms);
                }
            }
        }
        Cmd::Get { ns, key, sel, out, range } => {
            let s = Store::open_local(&sd)?;
            let o = s.head(&ns, &key, sel.resolve(&s)?)?;
            let mut w: Box<dyn Write> = match &out {
                Some(p) => Box::new(BufWriter::new(std::fs::File::create(p)?)),
                None => Box::new(BufWriter::new(std::io::stdout().lock())),
            };
            if let Some(r) = range {
                let (a, b) = r.split_once('-').ok_or_else(|| anyhow_lite::msg("range must be start-end".into()))?;
                let (a, b): (u64, u64) = (a.parse()?, b.parse()?);
                w.write_all(&s.read_range(&o, a, b.saturating_sub(a))?)?;
            } else {
                s.read_to(&o, &mut w)?;
            }
            w.flush()?;
        }
        Cmd::Rm { ns, keys } => {
            let s = Store::open_local_writer(&sd)?;
            let mut tx = s.begin()?;
            for k in &keys {
                s.head(&ns, k, Selector::Latest)?;
                tx.delete(&ns, k)?;
            }
            println!("committed seq {}", tx.commit()?.seq);
        }
        Cmd::Ls { ns, prefix, sel, versions, json } => {
            let s = Store::open_local(&sd)?;
            let nss = match ns { Some(n) => vec![n], None => s.namespaces() };
            let sel = sel.resolve(&s)?;
            let mut rows = Vec::new();
            for ns in nss {
                for o in s.list(&ns, &prefix, sel) {
                    if versions {
                        for v in s.versions(&ns, &o.key) {
                            rows.push(v);
                        }
                    } else {
                        rows.push(o);
                    }
                }
            }
            for o in rows {
                if json {
                    println!("{}", serde_json::json!({"ns": o.ns, "key": o.key, "version": o.version, "size": o.size, "ts_ms": o.ts_ms, "deleted": o.deleted, "root": o.root.to_hex(), "seq": o.seq}));
                } else {
                    println!("{}\t{}\tv{}\t{}\t{}{}", o.ns, o.key, o.version, o.size, o.root.short(), if o.deleted { "\t(deleted)" } else { "" });
                }
            }
        }
        Cmd::Snapshot { name } => {
            let s = Store::open_local_writer(&sd)?;
            let seq = s.seq();
            let mut tx = s.begin()?;
            tx.snapshot(&name)?;
            tx.commit()?;
            println!("snapshot {name:?} = seq {seq}");
        }
        Cmd::Search { ns, query, k, budget_bytes, budget_tokens, exact, scan, prefix, sel, since_ms, until_ms, max_per_key, refs_only, no_refresh, json } => {
            let s = Store::open_local(&sd)?;
            let sel = sel.resolve(&s)?;
            if scan {
                let t0 = Instant::now();
                let r = nmm_index::scan_exact(&s, &ns, &query, k, sel)?;
                let us = t0.elapsed().as_micros();
                for (key, v, off) in &r {
                    println!("nmm://{ns}/{key}?v={v}#bytes={off}-{}", off + query.len() as u64);
                }
                eprintln!("{} matches by full scan in {us} µs", r.len());
                return Ok(());
            }
            let ix = Index::open_or_create(&index_dir(&sd))?;
            if !no_refresh && !ix.is_read_only() && ix.indexed_seq() < s.seq() {
                ix.update(&s)?;
            }
            let mut q = Query::new(&ns, &query);
            q.k = k;
            q.budget_bytes = budget_bytes.or(budget_tokens.map(|t| t * 4)).unwrap_or(0);
            q.exact = exact;
            q.prefix = prefix;
            q.sel = sel;
            q.since_ms = since_ms;
            q.until_ms = until_ms;
            q.max_hits_per_key = max_per_key.filter(|&n| n > 0);
            q.fetch = !refs_only;
            let r = ix.search(&s, &q)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                for h in &r.hits {
                    println!("── {} (score {:.2}, line {}{})", h.reference, h.score, h.line,
                        if h.also_in > 0 { format!(", +{} identical", h.also_in) } else { String::new() });
                    if let Some(t) = &h.text {
                        println!("{}", t.trim_end());
                    }
                }
                eprintln!("{} hits, {} delivered{}, index seq {}/{}{}, {} µs",
                    r.hits.len(), human(r.delivered_bytes),
                    if r.budget_bytes > 0 { format!(" of {} budget", human(r.budget_bytes)) } else { String::new() },
                    r.index_seq, r.store_seq, if r.stale { " (STALE)" } else { "" }, r.timings.total_us);
            }
        }
        Cmd::Index { rebuild } => {
            let s = Store::open_local(&sd)?;
            if rebuild {
                // F1: never delete an index directory another process is writing.
                if let Ok(ix) = Index::open_or_create(&index_dir(&sd)) {
                    if ix.is_read_only() {
                        return Err(anyhow_lite::msg("index is locked by another writer (is `nmm serve` running?)".into()));
                    }
                    // removed while we hold the lock (unlinking a locked file is fine on Unix)
                    let _ = std::fs::remove_dir_all(index_dir(&sd));
                    drop(ix);
                }
                let _ = std::fs::remove_dir_all(index_dir(&sd));
            }
            let u = update_index(&sd, &s)?;
            println!("{}", serde_json::to_string_pretty(&u)?);
        }
        Cmd::Verify { shallow, json } => {
            let s = match Store::open_local(&sd) {
                Ok(s) => s,
                Err(e @ nmm_core::Error::Corrupt(_)) => {
                    // Phase 1 closure (D1): the catalog does not load. List every object version
                    // whose chunks are missing instead of only the first one `open` met.
                    let scan = Store::scan_references(std::sync::Arc::new(nmm_core::backend::LocalBackend::open(&sd)?))?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"open_error": e.to_string(), "reference_scan": scan}))?);
                    } else {
                        println!("ERROR: store does not open: {e}");
                        println!("reference scan of manifest seq {}: {} segments, {} put records, {} unreadable segments, {} object versions with missing chunks",
                            scan.manifest_seq, scan.segments, scan.put_records, scan.unreadable_segments.len(), scan.dangling.len());
                        for d in &scan.dangling {
                            println!("DANGLING: {}/{} v{} (seq {}): {} of {} chunks missing", d.ns, d.key, d.version, d.seq, d.missing_chunks, d.chunks);
                        }
                        println!("FAILED");
                    }
                    std::process::exit(2);
                }
                Err(e) => return Err(e.into()),
            };
            let t0 = Instant::now();
            let r = s.verify(!shallow)?;
            let el = t0.elapsed().as_secs_f64();
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("manifest seq {}: {} segments, {} object versions, {} chunks ({}) decoded and re-hashed in {:.2}s",
                    r.manifest_seq, r.segments, r.object_versions, r.chunks_verified, human(r.bytes_verified), el);
                for w in &r.warnings {
                    println!("warning: {w}");
                }
                if !r.orphans.is_empty() {
                    println!("{} orphan segments (from interrupted commits; safe to garbage-collect)", r.orphans.len());
                }
                for e in &r.errors {
                    println!("ERROR: {e}");
                }
                println!("{}", if r.errors.is_empty() { "OK" } else { "FAILED" });
            }
            if !r.errors.is_empty() {
                std::process::exit(2);
            }
        }
        Cmd::Stats { json } => {
            let s = Store::open_local(&sd)?;
            let st = s.stats()?;
            let ix = Index::open_or_create(&index_dir(&sd)).ok();
            let ixj = ix.as_ref().map(|i| serde_json::json!({"indexed_seq": i.indexed_seq(), "fragments": i.fragments(), "occurrences": i.occurrences(), "disk_bytes": i.disk_bytes()}));
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"store": st, "index": ixj}))?);
            } else {
                println!("manifest seq        {}", st.manifest_seq);
                println!("namespaces/objects  {} / {} ({} versions)", st.namespaces, st.objects, st.versions);
                println!("logical (latest)    {}", human(st.logical_bytes_latest));
                println!("logical (all vers.) {}", human(st.logical_bytes_all_versions));
                println!("unique chunks       {} ({})", st.unique_chunks, human(st.unique_chunk_bytes));
                println!("compressed frames   {}", human(st.stored_frame_bytes));
                println!("physical total      {} (metadata {})", human(st.physical_bytes), human(st.metadata_bytes));
                println!("dedup × compression {:.2}x × {:.2}x = {:.2}x overall (all overhead included)", st.dedup_ratio, st.compression_ratio, st.total_ratio);
                if let Some(i) = ix {
                    println!("index               seq {}, {} fragments, {} occurrences, {} on disk ({:.1}% of logical)",
                        i.indexed_seq(), i.fragments(), i.occurrences(), human(i.disk_bytes()),
                        100.0 * i.disk_bytes() as f64 / st.logical_bytes_all_versions.max(1) as f64);
                }
            }
        }
        Cmd::Bench { cmd } => bench::run(cmd)?,
        Cmd::Merge { small_bytes, fanout, max_input_bytes, dry_run } => {
            let s = Store::open_local_writer(&sd)?;
            let o = nmm_core::MergeOptions { small_bytes, fanout, max_input_bytes, dry_run, ..Default::default() };
            let r = s.merge_segments(&o)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::Serve {
            listen, threads, max_body, queue_depth, deadline_ms, max_connections, io_timeout_ms, write_timeout_ms, maintenance_secs,
            merge_max_input_bytes, gc_grace_secs, keep_manifests, gc_max_deletes, checkpoint_every, merge_every_commits, min_free_bytes, max_store_bytes,
        } => {
            use std::time::Duration;
            let limits = serve::Limits {
                queue_depth,
                deadline: Duration::from_millis(deadline_ms),
                max_connections,
                io_timeout: (io_timeout_ms > 0).then(|| Duration::from_millis(io_timeout_ms)),
                write_timeout: Duration::from_millis(write_timeout_ms.max(1)),
            };
            let maint = serve::Maintenance {
                interval: Duration::from_secs(maintenance_secs),
                merge: nmm_core::MergeOptions { max_input_bytes: merge_max_input_bytes, ..Default::default() },
                gc: nmm_core::GcOptions { grace: Duration::from_secs(gc_grace_secs), keep_manifests, keep_checkpoints: 2, dry_run: false, max_deletes: gc_max_deletes },
                checkpoint_every,
                merge_every_commits,
                min_free_bytes,
                max_store_bytes,
            };
            serve::run(&sd, &listen, threads, max_body, limits, maint)?
        }
    }
    Ok(())
}
