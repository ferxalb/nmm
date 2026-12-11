//! NMM retrieval: per-namespace partitioned lexical (BM25), exact, metadata and temporal search
//! over content-defined fragments, with bounded LRU partition caching, lazy loading, and
//! budget-aware delivery of verifiable references.
//!
//! # Architecture (Phase 1.1: per-namespace partitioning)
//! Each namespace `<ns>` owns an independent Tantivy index (`ns/<ns>/tantivy/`) and side log
//! (`ns/<ns>/frags.log`). Because every partition holds a single namespace:
//! - There is **no** `ns` boolean filter clause on queries, so Tantivy's Block-Max WAND pruning
//!   operates at full efficiency regardless of how many namespaces exist in the store.
//! - Partitions are loaded **lazily** on first query and held in a bounded LRU cache
//!   (`max_open_ns`, default 64, configurable via `NMM_INDEX_CACHE_NS`), keeping open file
//!   descriptors and RAM bounded even with hundreds or thousands of namespaces.
//! - Searches acquire an `Arc<NsPartition>` under a brief cache lock and execute fully
//!   concurrently without blocking writers or other readers.
//!
//! # Derived state & crash consistency
//! The index is *derived* from the store and can be deleted and rebuilt at any time.
//! Within each partition, the side log is appended and fsynced first, then Tantivy commits with
//! payload `{format: 2, seq, log_len}`. On open, the side log is truncated to `log_len`,
//! discarding any entries from an interrupted update. Global freshness (`index_seq`) is stored
//! atomically in `meta.json`.

pub mod fragment;
mod side;
pub use side::CheckpointPolicy;

use fragment::{fragment, looks_like_text, FragParams};
use nmm_core::enc::Enc;
use side::{NsSide, Occ, T_FRAG, T_OCC};
use nmm_core::store::{ObjectInfo, Selector, Store};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{Field, Schema, FAST, INDEXED, TEXT};
use tantivy::{Index as TIndex, IndexReader, ReloadPolicy, TantivyDocument};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] nmm_core::Error),
    #[error("index: {0}")]
    Tantivy(#[from] tantivy::TantivyError),
    #[error("index io: {0}")]
    Io(#[from] std::io::Error),
    #[error("index corrupt: {0}")]
    Corrupt(String),
}
pub type Result<T> = std::result::Result<T, Error>;

/// Objects larger than this are stored but not indexed (reported in update stats).
pub const MAX_INDEX_OBJECT: u64 = 256 << 20;

const INDEX_FORMAT: u32 = 2;
const DEFAULT_MAX_OPEN_NS: usize = 64;
/// Tantivy requires >= 15,000,000 bytes of indexing arena per writer thread. Phase 1.1 passed a
/// fixed 32 MiB total, which only satisfied that on <= 2 threads: on any host with >= 3 cores every
/// `update` failed with `InvalidArgument` (Phase 1.2 audit A6). 16 MiB/thread keeps the Phase 1.1
/// 2-thread footprint (32 MiB) and scales linearly (max 8 threads = 128 MiB).
const WRITER_ARENA_PER_THREAD: usize = 16 << 20;

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug)]
struct Payload {
    format: u32,
    seq: u64,
    log_len: u64,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct IndexMeta {
    format: u32,
    seq: u64,
    /// Per-namespace `(fragments, occurrences)` summary so stats work without loading all partitions.
    ns_stats: HashMap<String, (u64, u64)>,
}

struct NsPartition {
    index: TIndex,
    reader: IndexReader,
    f_fno: Field,
    f_body: Field,
    side: RwLock<NsSide>,
    log: Mutex<File>,
    payload: Mutex<Payload>,
    /// (store seq the visibility cache describes, its epoch). A new store seq starts a new epoch,
    /// invalidating every cached entry at once.
    vis_epoch: Mutex<(u64, u32)>,
    profile: OpenProfile,
}

impl NsPartition {
    fn epoch_for(&self, store_seq: u64, side: &NsSide) -> u32 {
        let mut g = self.vis_epoch.lock().unwrap();
        if g.0 != store_seq || g.1 == 0 {
            g.0 = store_seq;
            g.1 = g.1.wrapping_add(1);
            if g.1 == 0 {
                // epoch counter wrapped: forget everything so no stale entry can match again
                for v in &side.vis {
                    v.store(0, std::sync::atomic::Ordering::Relaxed);
                }
                g.1 = 1;
            }
        }
        g.1
    }
}

impl NsPartition {
    fn open_or_create(dir: &Path, policy: CheckpointPolicy) -> Result<Self> {
        let t_open = Instant::now();
        let tdir = dir.join("tantivy");
        fs::create_dir_all(&tdir)?;
        let mut sb = Schema::builder();
        sb.add_u64_field("fno", FAST | INDEXED);
        sb.add_text_field("body", TEXT);
        let schema = sb.build();
        let index = if tdir.join("meta.json").exists() {
            TIndex::open_in_dir(&tdir)?
        } else {
            TIndex::create_in_dir(&tdir, schema)?
        };
        let f_fno = index.schema().get_field("fno")?;
        let f_body = index.schema().get_field("body")?;
        let metas = index.load_metas()?;
        let payload: Payload = metas
            .payload
            .as_deref()
            .and_then(|p| serde_json::from_str(p).ok())
            .unwrap_or_default();
        let tantivy_open_us = t_open.elapsed().as_micros() as u64;
        let log_path = dir.join("frags.log");
        let mut log = File::options().read(true).write(true).create(true).truncate(false).open(&log_path)?;
        let len = log.metadata()?.len();
        if len < payload.log_len {
            return Err(Error::Corrupt(format!("side log shorter ({len}) than committed ({})", payload.log_len)));
        }
        if len > payload.log_len {
            log.set_len(payload.log_len)?;
            log.sync_all()?;
        }
        let t_side = Instant::now();
        let ckpt = dir.join(side::CKPT_FILE);
        let (mut side, load) = NsSide::load(&ckpt, &mut log, payload.log_len)?;
        // Bounded replay for indexes that predate checkpoints (or whose checkpoint was rejected):
        // checkpoint once now, so the next open replays at most the policy's tail. A failure here
        // only costs replay time later; the side log remains the source of truth.
        let mut wrote_ckpt = false;
        if policy.should_checkpoint(side.covered_log_len(), payload.log_len)
            && side.write_checkpoint(dir, &mut log, payload.log_len).is_ok()
        {
            wrote_ckpt = side.rebase(&ckpt).is_ok();
        }
        let side_us = t_side.elapsed().as_micros() as u64;
        log.seek(SeekFrom::End(0))?;
        let t_reader = Instant::now();
        let reader = index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?;
        let reader_us = t_reader.elapsed().as_micros() as u64;
        let profile = OpenProfile { tantivy_open_us, side_us, reader_us, load, wrote_checkpoint: wrote_ckpt };
        Ok(NsPartition {
            index,
            reader,
            f_fno,
            f_body,
            side: RwLock::new(side),
            log: Mutex::new(log),
            payload: Mutex::new(payload),
            vis_epoch: Mutex::new((u64::MAX, 0)),
            profile,
        })
    }
}

/// Where the time of one partition open went (Phase 1.3 cache-churn profiling).
#[derive(Clone, Copy, Debug, Default)]
struct OpenProfile {
    tantivy_open_us: u64,
    side_us: u64,
    reader_us: u64,
    load: side::LoadInfo,
    wrote_checkpoint: bool,
}

struct NsCache {
    max_open: usize,
    tick: u64,
    entries: HashMap<String, (u64, Arc<NsPartition>)>,
    /// Every partition instance alive in this process, cached or not (e.g. evicted while an
    /// `update` or a search still holds it). A miss first revives a live instance so that at most
    /// one `NsPartition` per namespace exists at a time (Phase 1.2 audit A5).
    live: HashMap<String, std::sync::Weak<NsPartition>>,
    /// Per-namespace single-flight gates for partition opening (Phase 1.3). A miss on one
    /// namespace no longer waits for an unrelated namespace's open.
    opening: HashMap<String, Arc<Mutex<()>>>,
    hits: u64,
    misses: u64,
    evictions: u64,
    opens: u64,
    open_us_total: u64,
    open_us_max: u64,
    checkpoint_opens: u64,
    replayed_log_bytes: u64,
    rejected_checkpoints: u64,
}

impl NsCache {
    fn new(max_open: usize) -> Self {
        NsCache {
            max_open: max_open.max(1),
            tick: 0,
            entries: HashMap::new(),
            live: HashMap::new(),
            opening: HashMap::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
            opens: 0,
            open_us_total: 0,
            open_us_max: 0,
            checkpoint_opens: 0,
            replayed_log_bytes: 0,
            rejected_checkpoints: 0,
        }
    }
    fn get(&mut self, ns: &str) -> Option<Arc<NsPartition>> {
        if let Some((t, p)) = self.entries.get_mut(ns) {
            self.tick += 1;
            *t = self.tick;
            self.hits += 1;
            return Some(p.clone());
        }
        self.misses += 1;
        None
    }
    /// Insert (or refresh) `ns`; returns the evicted partitions so the caller can drop them after
    /// releasing the cache lock (dropping the last handle frees the side table and unmaps files).
    #[must_use]
    fn insert(&mut self, ns: String, p: Arc<NsPartition>) -> Vec<Arc<NsPartition>> {
        self.live.insert(ns.clone(), Arc::downgrade(&p));
        if self.live.len() > 2 * self.max_open + 16 {
            self.live.retain(|_, w| w.strong_count() > 0);
        }
        self.tick += 1;
        self.entries.insert(ns, (self.tick, p));
        self.evict_to_capacity()
    }
    #[must_use]
    fn evict_to_capacity(&mut self) -> Vec<Arc<NsPartition>> {
        let mut out = Vec::new();
        while self.entries.len() > self.max_open {
            let Some(victim) = self.entries.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else { break };
            if let Some((_, p)) = self.entries.remove(&victim) {
                out.push(p);
            }
            self.evictions += 1;
        }
        out
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct CacheStats {
    pub open_partitions: usize,
    pub max_open: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    /// Partition opens from disk (misses that were not served by a live instance).
    pub opens: u64,
    pub open_ms_total: f64,
    pub open_ms_max: f64,
    /// Opens that loaded a side-table checkpoint, and side-log bytes replayed by all opens.
    pub checkpoint_opens: u64,
    pub replayed_log_bytes: u64,
    pub rejected_checkpoints: u64,
    /// Resources held by cached partitions: side-table heap bytes (anonymous memory) and
    /// memory-mapped checkpoint bytes (file-backed; resident only where touched).
    pub side_heap_bytes: u64,
    pub side_mapped_bytes: u64,
}

pub struct Index {
    dir: PathBuf,
    meta: RwLock<IndexMeta>,
    cache: Mutex<NsCache>,
    update_lock: Mutex<()>,
    pub params: FragParams,
    pub threads: usize,
    /// When side-table checkpoints are written (Phase 1.3); see [`CheckpointPolicy`].
    pub ckpt_policy: CheckpointPolicy,
}

#[derive(Debug, Default, Serialize)]
pub struct UpdateStats {
    pub from_seq: u64,
    pub to_seq: u64,
    pub versions_seen: u64,
    pub versions_indexed: u64,
    pub skipped_binary: u64,
    pub skipped_large: u64,
    pub bytes_scanned: u64,
    pub fragments_total: u64,
    pub fragments_new: u64,
    pub fragment_bytes_new: u64,
    pub namespaces_updated: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug)]
pub struct Query {
    pub ns: String,
    pub text: String,
    pub k: usize,
    /// Maximum bytes of fragment text to deliver (0 = unlimited).
    pub budget_bytes: usize,
    /// Require the literal `text` to occur (case-sensitive) in the delivered fragment.
    pub exact: bool,
    pub prefix: Option<String>,
    pub sel: Selector,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
    /// Fetch fragment text from the store (false = references only).
    pub fetch: bool,
}

impl Query {
    pub fn new(ns: &str, text: &str) -> Self {
        Query {
            ns: ns.into(),
            text: text.into(),
            k: 10,
            budget_bytes: 0,
            exact: false,
            prefix: None,
            sel: Selector::Latest,
            since_ms: None,
            until_ms: None,
            fetch: true,
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct Hit {
    pub score: f32,
    /// Namespace of the hit; set only by cross-namespace queries (`ns = "a,b,c"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ns: Option<String>,
    pub key: String,
    pub version: u64,
    /// Stable, verifiable reference: `nmm://ns/key?v=N#bytes=a-b&root=…`.
    #[serde(rename = "ref")]
    pub reference: String,
    pub offset: u64,
    pub len: u32,
    pub line: u32,
    pub object_root: String,
    pub fragment: String,
    /// Other visible locations holding byte-identical text (delivered once).
    pub also_in: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Serialize, Default)]
pub struct Timings {
    pub index_us: u64,
    pub resolve_us: u64,
    pub fetch_us: u64,
    pub total_us: u64,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub query: String,
    pub ns: String,
    pub store_seq: u64,
    pub index_seq: u64,
    pub stale: bool,
    pub hits: Vec<Hit>,
    pub delivered_bytes: u64,
    pub budget_bytes: u64,
    pub truncated_by_budget: bool,
    pub candidates_examined: u64,
    pub timings: Timings,
}

impl Index {
    pub fn open_or_create(dir: &Path) -> Result<Index> {
        fs::create_dir_all(dir.join("ns"))?;
        let meta_path = dir.join("meta.json");
        let meta: IndexMeta = if meta_path.exists() {
            let b = fs::read(&meta_path)?;
            let m: IndexMeta = serde_json::from_slice(&b).map_err(|e| Error::Corrupt(format!("index meta: {e}")))?;
            if m.format != INDEX_FORMAT {
                return Err(Error::Corrupt(format!("unsupported index format {}", m.format)));
            }
            m
        } else {
            IndexMeta { format: INDEX_FORMAT, seq: 0, ns_stats: HashMap::new() }
        };
        let max_open = std::env::var("NMM_INDEX_CACHE_NS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_MAX_OPEN_NS);
        Ok(Index {
            dir: dir.to_owned(),
            meta: RwLock::new(meta),
            cache: Mutex::new(NsCache::new(max_open)),
            update_lock: Mutex::new(()),
            params: FragParams::default(),
            threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8),
            // NMM_INDEX_CKPT=0 disables writing side-table checkpoints (existing ones still load)
            ckpt_policy: if std::env::var("NMM_INDEX_CKPT").is_ok_and(|v| v == "0") {
                CheckpointPolicy { min_tail: u64::MAX, max_tail: u64::MAX }
            } else {
                CheckpointPolicy::default()
            },
        })
    }

    pub fn set_max_open_ns(&self, max_open: usize) {
        let victims = {
            let mut c = self.cache.lock().unwrap();
            c.max_open = max_open.max(1);
            c.evict_to_capacity()
        };
        drop(victims);
    }

    pub fn cache_stats(&self) -> CacheStats {
        let (mut st, parts) = {
            let c = self.cache.lock().unwrap();
            let st = CacheStats {
                open_partitions: c.entries.len(),
                max_open: c.max_open,
                hits: c.hits,
                misses: c.misses,
                evictions: c.evictions,
                opens: c.opens,
                open_ms_total: c.open_us_total as f64 / 1e3,
                open_ms_max: c.open_us_max as f64 / 1e3,
                checkpoint_opens: c.checkpoint_opens,
                replayed_log_bytes: c.replayed_log_bytes,
                rejected_checkpoints: c.rejected_checkpoints,
                side_heap_bytes: 0,
                side_mapped_bytes: 0,
            };
            (st, c.entries.values().map(|e| e.1.clone()).collect::<Vec<_>>())
        };
        for p in parts {
            let side = p.side.read().unwrap();
            st.side_heap_bytes += side.heap_bytes();
            st.side_mapped_bytes += side.mapped_bytes();
        }
        st
    }

    fn ns_dir(&self, ns: &str) -> PathBuf {
        self.dir.join("ns").join(ns)
    }

    /// Cached partition, or open it. Invariant A5 (one instance per namespace per process): opens
    /// of one namespace are serialized by its single-flight gate, and under the gate a live
    /// instance (cached or evicted-but-held) is always reused before opening from disk.
    fn get_or_open_ns(&self, ns: &str, create: bool) -> Result<Option<Arc<NsPartition>>> {
        let gate = {
            let mut c = self.cache.lock().unwrap();
            if let Some(p) = c.get(ns) {
                return Ok(Some(p));
            }
            c.opening.entry(ns.to_string()).or_default().clone()
        };
        let _flight = gate.lock().unwrap();
        let release = |c: &mut NsCache| {
            // the map's handle + ours: nobody else waits on this gate, so retire it
            if c.opening.get(ns).is_some_and(|g| Arc::ptr_eq(g, &gate) && Arc::strong_count(g) == 2) {
                c.opening.remove(ns);
            }
        };
        let victims;
        {
            let mut c = self.cache.lock().unwrap();
            let found = c.entries.get(ns).map(|e| e.1.clone()).or_else(|| c.live.get(ns).and_then(|w| w.upgrade()));
            if let Some(p) = found {
                // opened by another thread while we waited, or evicted but still held: reuse it
                victims = c.insert(ns.to_string(), p.clone());
                release(&mut c);
                drop(c);
                drop(victims);
                return Ok(Some(p));
            }
        }
        let d = self.ns_dir(ns);
        if !create && !d.join("tantivy").join("meta.json").exists() {
            release(&mut self.cache.lock().unwrap());
            return Ok(None);
        }
        let t0 = Instant::now();
        let opened = NsPartition::open_or_create(&d, self.ckpt_policy);
        let us = t0.elapsed().as_micros() as u64;
        let mut c = self.cache.lock().unwrap();
        let part = match opened {
            Ok(p) => Arc::new(p),
            Err(e) => {
                release(&mut c);
                return Err(e);
            }
        };
        c.opens += 1;
        c.open_us_total += us;
        c.open_us_max = c.open_us_max.max(us);
        let load = part.profile.load;
        c.checkpoint_opens += load.from_checkpoint as u64;
        c.replayed_log_bytes += load.replayed_bytes;
        c.rejected_checkpoints += load.rejected_checkpoint as u64;
        victims = c.insert(ns.to_string(), part.clone());
        release(&mut c);
        drop(c);
        drop(victims);
        if std::env::var_os("NMM_INDEX_PROFILE_OPEN").is_some() {
            let p = part.profile;
            eprintln!(
                "nmm-index open ns={ns} total_us={us} tantivy_us={} side_us={} reader_us={} ckpt={} ckpt_log={} replayed={} rejected={} wrote_ckpt={}",
                p.tantivy_open_us, p.side_us, p.reader_us, load.from_checkpoint, load.checkpoint_log_len, load.replayed_bytes, load.rejected_checkpoint, p.wrote_checkpoint
            );
        }
        Ok(Some(part))
    }

    fn save_meta(&self, meta: &IndexMeta) -> Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!("meta-{}-{n}.json.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(meta).unwrap();
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, self.dir.join("meta.json"))?;
        Ok(())
    }

    pub fn indexed_seq(&self) -> u64 {
        self.meta.read().unwrap().seq
    }

    pub fn fragments(&self) -> u64 {
        self.meta.read().unwrap().ns_stats.values().map(|(f, _)| *f).sum()
    }

    pub fn occurrences(&self) -> u64 {
        self.meta.read().unwrap().ns_stats.values().map(|(_, o)| *o).sum()
    }

    pub fn namespace_fragments(&self, ns: &str) -> u64 {
        self.meta.read().unwrap().ns_stats.get(ns).map(|(f, _)| *f).unwrap_or(0)
    }

    pub fn disk_bytes(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            fs::read_dir(p)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| {
                            let m = e.metadata().unwrap();
                            if m.is_dir() { walk(&e.path()) } else { m.len() }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        walk(&self.dir)
    }

    /// Bring per-namespace index partitions up to the store's current manifest sequence.
    /// Only namespaces with new object versions since `indexed_seq()` are opened and updated.
    pub fn update(&self, store: &Store) -> Result<UpdateStats> {
        let t0 = Instant::now();
        let _guard = self.update_lock.lock().unwrap();
        let from_seq = self.meta.read().unwrap().seq;
        let to = store.seq();
        let mut stats = UpdateStats { from_seq, to_seq: to, ..Default::default() };
        if to <= from_seq {
            return Ok(stats);
        }

        // Group pending object versions by namespace so each partition updates independently.
        let mut by_ns: HashMap<String, Vec<Arc<ObjectInfo>>> = HashMap::new();
        for ns in store.namespaces() {
            let mut vs: Vec<Arc<ObjectInfo>> = store
                .all_versions_since(&ns, from_seq)
                .into_iter()
                .filter(|o| o.seq <= to)
                .collect();
            if !vs.is_empty() {
                vs.sort_by_key(|o| (o.seq, o.key.clone(), o.version));
                stats.versions_seen += vs.len() as u64;
                by_ns.insert(ns, vs);
            }
        }

        let mut ns_list: Vec<String> = by_ns.keys().cloned().collect();
        ns_list.sort();

        let mut updated_counts: Vec<(String, u64, u64)> = Vec::new();
        for ns in ns_list {
            let todo = by_ns.remove(&ns).unwrap();
            let part = self.get_or_open_ns(&ns, true)?.unwrap();
            // Phase 1.3 audit E2: partitions commit before `meta.json` records the new global seq,
            // so after a crash (or a failure in a later partition) between the two, a retry would
            // re-index versions this partition already committed, duplicating their occurrences
            // (wrong `also_in`, growing logs). The partition's own committed seq is authoritative.
            let done = part.payload.lock().unwrap().seq;
            let todo: Vec<Arc<ObjectInfo>> = todo.into_iter().filter(|o| o.seq > done).collect();
            if todo.is_empty() {
                let side = part.side.read().unwrap();
                updated_counts.push((ns, side.n_frags() as u64, side.n_occs() as u64));
                continue;
            }
            let (nf, no) = match self.update_partition(store, &ns, &part, &todo, to, &mut stats) {
                Ok(c) => c,
                Err(e) => {
                    // The in-memory side table may hold entries whose log records were never made
                    // durable (and Tantivy documents that were never committed). Discard this
                    // instance so the next use reopens from the committed log (Phase 1.3 E1).
                    self.discard_partition(&ns, &part);
                    return Err(e);
                }
            };
            updated_counts.push((ns, nf, no));
            stats.namespaces_updated += 1;
        }

        {
            let mut meta = self.meta.write().unwrap();
            meta.seq = to;
            for (ns, nf, no) in updated_counts {
                meta.ns_stats.insert(ns, (nf, no));
            }
            self.save_meta(&meta)?;
        }
        stats.elapsed_ms = t0.elapsed().as_millis() as u64;
        Ok(stats)
    }

    /// Index `todo` (versions of one namespace, ascending seq) into `part` and commit it at `to`.
    fn update_partition(&self, store: &Store, ns: &str, part: &NsPartition, todo: &[Arc<ObjectInfo>], to: u64, stats: &mut UpdateStats) -> Result<(u64, u64)> {
        let mut writer: tantivy::IndexWriter<TantivyDocument> =
            part.index.writer_with_num_threads(self.threads, self.threads * WRITER_ARENA_PER_THREAD)?;
        let mut log = Enc::new();

        let mut i = 0;
        while i < todo.len() {
            let mut j = i;
            let mut bytes = 0u64;
            while j < todo.len() && (bytes < (128 << 20) || j == i) {
                bytes += todo[j].size.min(MAX_INDEX_OBJECT);
                j += 1;
            }
            type Prepared = Option<(Vec<u8>, Vec<(fragment::Frag, [u8; 16])>)>;
            let prepared: Vec<std::result::Result<Prepared, nmm_core::Error>> = todo[i..j]
                .par_iter()
                .map(|o| {
                    if o.deleted || o.size > MAX_INDEX_OBJECT {
                        return Ok(None);
                    }
                    let head = store.read_range(o, 0, 8192)?;
                    if !looks_like_text(&head) {
                        return Ok(None);
                    }
                    let mut data = Vec::with_capacity(o.size as usize);
                    store.read_to(o, &mut data)?;
                    let frags = fragment(&data, self.params)
                        .into_iter()
                        .map(|f| {
                            let h = blake3::hash(&data[f.off as usize..(f.off + f.len as u64) as usize]);
                            (f, h.as_bytes()[..16].try_into().unwrap())
                        })
                        .collect();
                    Ok(Some((data, frags)))
                })
                .collect();

            let mut side = part.side.write().unwrap();
            for (o, p) in todo[i..j].iter().zip(prepared) {
                let Some((data, frags)) = p? else {
                    if !o.deleted {
                        if o.size > MAX_INDEX_OBJECT {
                            stats.skipped_large += 1;
                        } else {
                            stats.skipped_binary += 1;
                        }
                    }
                    continue;
                };
                stats.versions_indexed += 1;
                stats.bytes_scanned += data.len() as u64;
                let kid = side.intern_key(&o.key, &mut log);
                for (f, h) in frags {
                    stats.fragments_total += 1;
                    let fno = match side.find_frag(&h) {
                        Some(n) => n,
                        None => {
                            let fno = side.add_frag(h);
                            log.u8(T_FRAG);
                            log.buf.extend_from_slice(&h);
                            let text = String::from_utf8_lossy(&data[f.off as usize..(f.off + f.len as u64) as usize]);
                            let mut doc = TantivyDocument::default();
                            doc.add_u64(part.f_fno, fno as u64);
                            doc.add_text(part.f_body, &text);
                            writer.add_document(doc)?;
                            stats.fragments_new += 1;
                            stats.fragment_bytes_new += f.len as u64;
                            fno
                        }
                    };
                    side.add_occ(fno, Occ { key: kid, version: o.version, off: f.off, len: f.len, line: f.line });
                    log.u8(T_OCC);
                    log.varint(fno as u64);
                    log.varint(kid as u64);
                    log.varint(o.version);
                    log.varint(f.off);
                    log.varint(f.len as u64);
                    log.varint(f.line as u64);
                }
            }
            i = j;
        }

        // Durability order: side log first, then Tantivy commit referencing its exact length.
        let new_len = {
            let mut lf = part.log.lock().unwrap();
            lf.write_all(&log.buf)?;
            lf.sync_all()?;
            lf.stream_position()?
        };
        let payload = Payload { format: INDEX_FORMAT, seq: to, log_len: new_len };
        let mut pc = writer.prepare_commit()?;
        pc.set_payload(&serde_json::to_string(&payload).unwrap());
        pc.commit()?;
        writer.wait_merging_threads()?;
        part.reader.reload()?;
        *part.payload.lock().unwrap() = payload;

        // Bounded replay (Phase 1.3): after the commit the side table describes exactly the
        // first `new_len` log bytes, so it can be checkpointed. Checkpoint failure is not an
        // update failure: the log stays authoritative and the next open replays more.
        // The checkpoint is written under the *read* lock: `update_lock` (held by this call) is the
        // only path that mutates side tables, so the table cannot change meanwhile and searches
        // are not blocked. The write lock is taken only to swap in the new base (rebase checks
        // that the checkpoint describes the current table).
        let ckpt_written = {
            let side = part.side.read().unwrap();
            let mut written = false;
            if self.ckpt_policy.should_checkpoint(side.covered_log_len(), new_len) {
                let mut lf = part.log.lock().unwrap();
                written = side.write_checkpoint(&self.ns_dir(ns), &mut lf, new_len).is_ok();
                lf.seek(SeekFrom::End(0))?;
            }
            written
        };
        let mut side = part.side.write().unwrap();
        if ckpt_written {
            let _ = side.rebase(&self.ns_dir(ns).join(side::CKPT_FILE));
        }
        Ok((side.n_frags() as u64, side.n_occs() as u64))
    }

    /// Check the whole-body checksum of every partition's side-table checkpoint (O(index size)).
    /// Opening only validates structure and the header checksum (INVARIANTS I-IX3); this is the
    /// full check. Returns the namespaces whose loaded checkpoint failed verification.
    pub fn verify_checkpoints(&self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        let mut names: Vec<String> = self.meta.read().unwrap().ns_stats.keys().cloned().collect();
        names.sort();
        for ns in names {
            if let Some(p) = self.get_or_open_ns(&ns, false)? {
                if !p.side.read().unwrap().verify_base() {
                    bad.push(ns);
                }
            }
        }
        Ok(bad)
    }

    /// Drop a partition instance from the cache and the live set (after a failed update).
    fn discard_partition(&self, ns: &str, part: &Arc<NsPartition>) {
        let victim = {
            let mut c = self.cache.lock().unwrap();
            if c.live.get(ns).and_then(|w| w.upgrade()).is_some_and(|p| Arc::ptr_eq(&p, part)) {
                c.live.remove(ns);
            }
            match c.entries.get(ns) {
                Some(e) if Arc::ptr_eq(&e.1, part) => c.entries.remove(ns),
                _ => None,
            }
        };
        drop(victim);
    }

    /// Lexical (BM25) / exact search over a single namespace partition with pure Block-Max WAND
    /// pruning, metadata + temporal filters, and budget-aware delivery.
    pub fn search(&self, store: &Store, q: &Query) -> Result<SearchResponse> {
        let t0 = Instant::now();
        let store_seq = store.seq();
        let index_seq = self.indexed_seq();
        if q.ns.contains(',') {
            return self.search_multi(store, q, t0, store_seq, index_seq);
        }

        let Some(part) = self.get_or_open_ns(&q.ns, false)? else {
            return Ok(SearchResponse {
                query: q.text.clone(),
                ns: q.ns.clone(),
                store_seq,
                index_seq,
                stale: index_seq < store_seq,
                hits: Vec::new(),
                delivered_bytes: 0,
                budget_bytes: q.budget_bytes as u64,
                truncated_by_budget: false,
                candidates_examined: 0,
                timings: Timings { total_us: t0.elapsed().as_micros() as u64, ..Default::default() },
            });
        };

        let searcher = part.reader.searcher();
        let mut parser = QueryParser::for_index(&part.index, vec![part.f_body]);
        if q.exact {
            parser.set_conjunction_by_default();
        }
        // Pure text query — no namespace clause, so Block-Max WAND prunes at full speed!
        let (query, _errs) = parser.parse_query_lenient(&q.text);
        let side = part.side.read().unwrap();

        let mut hits: Vec<Hit> = Vec::new();
        let mut delivered = 0u64;
        let mut truncated = false;
        let mut examined = 0u64;
        let mut timings = Timings::default();
        let mut seen_fno = std::collections::HashSet::new();
        // Phase 1.1 rule kept deliberately: starting nearer k (k + max(k/2,4)) cut refs-only p95 by
        // 18-24% but changed which equal-score documents survive the top-k boundary (Block-Max WAND
        // prunes on score <= threshold), altering 4/4000 tuning-set hit lists. Rejected (docs/REGRESSIONS.md).
        let mut limit = (q.k * 4).max(16);
        let mut budget_skips = 0usize;
        let mut cols: HashMap<u32, tantivy::columnar::Column<u64>> = HashMap::new();
        // Visibility fast path: Latest selector, no time filters (prefix is checked per key).
        let fast = matches!(q.sel, Selector::Latest) && q.since_ms.is_none() && q.until_ms.is_none();
        let epoch = if fast { part.epoch_for(store_seq, &side) } else { 0 };

        'outer: loop {
            let ti = Instant::now();
            let top = searcher.search(&query, &TopDocs::with_limit(limit).order_by_score())?;
            timings.index_us += ti.elapsed().as_micros() as u64;
            let exhausted = top.len() < limit;
            for (score, addr) in top {
                let col = match cols.get(&addr.segment_ord) {
                    Some(c) => c,
                    None => {
                        let c = searcher.segment_reader(addr.segment_ord).fast_fields().u64("fno")?;
                        cols.entry(addr.segment_ord).or_insert(c)
                    }
                };
                let fno = col.first(addr.doc_id).ok_or_else(|| Error::Corrupt("doc without fno".into()))? as u32;
                if !seen_fno.insert(fno) {
                    continue;
                }
                examined += 1;
                let tr = Instant::now();
                let cached = if fast { resolve_latest_cached(store, &q.ns, &side, fno, epoch, q.prefix.as_deref()) } else { None };
                let (first, also) = match cached {
                    Some(r) => r,
                    None => resolve_slow(store, q, &side, fno),
                };
                timings.resolve_us += tr.elapsed().as_micros() as u64;
                let Some((o, info)) = first else { continue };
                if q.budget_bytes > 0 && delivered + o.len as u64 > q.budget_bytes as u64 {
                    truncated = true;
                    budget_skips += 1;
                    if q.budget_bytes as u64 - delivered < 256 || budget_skips >= 2 * q.k.max(4) {
                        break 'outer;
                    }
                    continue;
                }
                let tf = Instant::now();
                let text = if q.fetch || q.exact {
                    // Prefix decode + exact verification against the fragment's BLAKE3 (falls back
                    // to whole-chunk verification on any mismatch): see Store::read_fragment.
                    let b = store.read_fragment(&info, o.off, o.len as u64, side.frag_hash(fno).ok_or_else(|| Error::Corrupt("fragment number out of range".into()))?)?;
                    Some(String::from_utf8_lossy(&b).into_owned())
                } else {
                    None
                };
                timings.fetch_us += tf.elapsed().as_micros() as u64;
                if q.exact && !text.as_deref().is_some_and(|t| t.contains(q.text.as_str())) {
                    continue;
                }
                delivered += o.len as u64;
                hits.push(Hit {
                    score,
                    ns: None,
                    key: info.key.clone(),
                    version: o.version,
                    reference: format!(
                        "nmm://{}/{}?v={}#bytes={}-{}&root={}",
                        q.ns,
                        info.key,
                        o.version,
                        o.off,
                        o.off + o.len as u64,
                        info.root.short()
                    ),
                    offset: o.off,
                    len: o.len,
                    line: o.line,
                    object_root: info.root.to_hex(),
                    fragment: side.frag_hash(fno).map(|h| h.iter().map(|b| format!("{b:02x}")).collect()).unwrap_or_default(),
                    also_in: also,
                    text: if q.fetch { text } else { None },
                });
                if hits.len() >= q.k {
                    break 'outer;
                }
            }
            if exhausted || limit >= 65_536 {
                break;
            }
            limit *= 4;
        }
        timings.total_us = t0.elapsed().as_micros() as u64;
        Ok(SearchResponse {
            query: q.text.clone(),
            ns: q.ns.clone(),
            store_seq,
            index_seq,
            stale: index_seq < store_seq,
            hits,
            delivered_bytes: delivered,
            budget_bytes: q.budget_bytes as u64,
            truncated_by_budget: truncated,
            candidates_examined: examined,
            timings,
        })
    }
}

/// Brute-force exact scan over visible objects (no index): the correctness and latency baseline
/// for `exact` search.
pub fn scan_exact(store: &Store, ns: &str, needle: &str, k: usize, sel: Selector) -> nmm_core::Result<Vec<(String, u64, u64)>> {
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    let mut out = Vec::new();
    for o in store.list(ns, "", sel) {
        let mut data = Vec::with_capacity(o.size as usize);
        store.read_to(&o, &mut data)?;
        for pos in finder.find_iter(&data) {
            out.push((o.key.clone(), o.version, pos as u64));
            if out.len() >= k {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod p12_tests {
    use super::*;

    /// A5: with `max_open` partitions, an evicted partition still held by an in-flight `update`
    /// (or search) was re-opened from disk as a *second* instance. The second instance truncated
    /// the side log the updater had just appended (later surfacing as "side log shorter than
    /// committed") and was cached with a stale reader that never reloaded. One instance per
    /// namespace must exist per process while any holder is alive.
    #[test]
    fn evicted_but_held_partition_is_reused_not_reopened() {
        let d = tempfile::tempdir().unwrap();
        let ix = Index::open_or_create(d.path()).unwrap();
        ix.set_max_open_ns(1);
        let a1 = ix.get_or_open_ns("a", true).unwrap().unwrap();
        let _b = ix.get_or_open_ns("b", true).unwrap().unwrap(); // evicts "a" from the LRU
        let a2 = ix.get_or_open_ns("a", false).unwrap().unwrap();
        assert!(Arc::ptr_eq(&a1, &a2), "a second NsPartition instance was opened for a live namespace");
    }
}

type Resolved = (Option<(Occ, Arc<ObjectInfo>)>, u32);

/// Phase 1.1 resolution (any selector/filters): one `Store::head` per occurrence. Primary =
/// smallest `(key, offset)` among visible occurrences; `also_in` = the other visible ones.
fn resolve_slow(store: &Store, q: &Query, side: &NsSide, fno: u32) -> Resolved {
    let mut first: Option<(Occ, Arc<ObjectInfo>)> = None;
    let mut also = 0u32;
    for o in side.occs(fno) {
        let Some(key) = side.key_name(o.key) else { continue };
        if let Some(p) = &q.prefix {
            if !key.starts_with(p.as_str()) {
                continue;
            }
        }
        let Ok(info) = store.head(&q.ns, key, q.sel) else { continue };
        if info.version != o.version || q.since_ms.is_some_and(|s| info.ts_ms < s) || q.until_ms.is_some_and(|u| info.ts_ms > u) {
            continue;
        }
        match &first {
            None => first = Some((o, info)),
            Some((f, _)) => {
                also += 1;
                if (key, o.off) < (side.key_name(f.key).unwrap_or(""), f.off) {
                    first = Some((o, info));
                }
            }
        }
    }
    (first, also)
}

/// Same result as [`resolve_slow`] for `Selector::Latest` without time filters, using the
/// per-key visibility cache. Returns `None` to request the slow path (a commit raced with the
/// query and the primary's cached version no longer matches the store).
fn resolve_latest_cached(store: &Store, ns: &str, side: &NsSide, fno: u32, epoch: u32, prefix: Option<&str>) -> Option<Resolved> {
    use std::sync::atomic::Ordering::Relaxed;
    const ABSENT: u64 = 1 << 31;
    const VMASK: u64 = ABSENT - 1;
    let visible = |kid: u32, key: &str| -> Option<u64> {
        let slot = &side.vis[kid as usize];
        let e = slot.load(Relaxed);
        if (e >> 32) as u32 == epoch {
            return if e & ABSENT != 0 { None } else { Some(e & VMASK) };
        }
        let v = store.head(ns, key, Selector::Latest).ok().map(|i| i.version);
        match v {
            Some(x) if x < VMASK => slot.store(((epoch as u64) << 32) | x, Relaxed),
            Some(_) => {} // too large to cache: always ask the store
            None => slot.store(((epoch as u64) << 32) | ABSENT, Relaxed),
        }
        v
    };
    let mut first: Option<Occ> = None;
    let mut also = 0u32;
    for o in side.occs(fno) {
        let Some(key) = side.key_name(o.key) else { continue };
        if prefix.is_some_and(|p| !key.starts_with(p)) {
            continue;
        }
        if visible(o.key, key) != Some(o.version) {
            continue;
        }
        match &first {
            None => first = Some(o),
            Some(f) => {
                also += 1;
                if (key, o.off) < (side.key_name(f.key).unwrap_or(""), f.off) {
                    first = Some(o);
                }
            }
        }
    }
    let Some(o) = first else { return Some((None, 0)) };
    let info = store.head(ns, side.key_name(o.key)?, Selector::Latest).ok()?;
    if info.version != o.version {
        return None; // raced with a commit: let the slow path decide
    }
    Some((Some((o, info)), also))
}

/// BM25 statistics summed over several partitions: scoring every partition with these makes each
/// document's score equal to its score in one index holding all the partitions' documents.
struct GlobalStats<'a>(&'a [tantivy::Searcher]);

impl tantivy::query::Bm25StatisticsProvider for GlobalStats<'_> {
    fn total_num_tokens(&self, field: Field) -> tantivy::Result<u64> {
        self.0.iter().map(|s| tantivy::query::Bm25StatisticsProvider::total_num_tokens(s, field)).sum()
    }
    fn total_num_docs(&self) -> tantivy::Result<u64> {
        self.0.iter().map(|s| tantivy::query::Bm25StatisticsProvider::total_num_docs(s)).sum()
    }
    fn doc_freq(&self, term: &tantivy::Term) -> tantivy::Result<u64> {
        self.0.iter().map(|s| tantivy::query::Bm25StatisticsProvider::doc_freq(s, term)).sum()
    }
}

impl Index {
    /// Cross-namespace search (`q.ns = "a,b,c"`), Phase 1.2.
    ///
    /// Ranking semantics (defined): **global BM25 over the union** of the selected namespaces'
    /// fragment documents, where each (namespace, unique fragment) is one document. N, average
    /// document length and per-term document frequency are summed over the partitions
    /// ([`GlobalStats`]), so every score equals the score that document would get in a single index
    /// holding all selected partitions. Candidates are consumed in (score desc, namespace asc,
    /// per-partition Tantivy order) order. Exactness of the merge: a candidate is consumed only
    /// once its score is strictly above the lowest score returned by every partition that may
    /// still hold unseen documents (the watermark); otherwise all partitions are re-queried with a
    /// 4x larger limit (as the single-namespace path grows its limit). Visibility, dedup within a
    /// namespace, budget packing and verified fetch are exactly the single-namespace rules.
    fn search_multi(&self, store: &Store, q: &Query, t0: Instant, store_seq: u64, index_seq: u64) -> Result<SearchResponse> {
        let mut names: Vec<&str> = q.ns.split(',').filter(|x| !x.is_empty()).collect();
        names.sort_unstable();
        names.dedup();
        let mut parts: Vec<(String, Arc<NsPartition>)> = Vec::new();
        for n in names {
            nmm_core::keys::validate_ns(n)?;
            if let Some(p) = self.get_or_open_ns(n, false)? {
                parts.push((n.to_string(), p));
            }
        }
        let searchers: Vec<tantivy::Searcher> = parts.iter().map(|(_, p)| p.reader.searcher()).collect();
        let stats = GlobalStats(&searchers);
        let queries: Vec<Box<dyn tantivy::query::Query>> = parts
            .iter()
            .map(|(_, p)| {
                let mut parser = QueryParser::for_index(&p.index, vec![p.f_body]);
                if q.exact {
                    parser.set_conjunction_by_default();
                }
                parser.parse_query_lenient(&q.text).0
            })
            .collect();
        let sides: Vec<_> = parts.iter().map(|(_, p)| p.side.read().unwrap()).collect();
        let fast = matches!(q.sel, Selector::Latest) && q.since_ms.is_none() && q.until_ms.is_none();
        let epochs: Vec<u32> = parts.iter().zip(&sides).map(|((_, p), side)| if fast { p.epoch_for(store_seq, side) } else { 0 }).collect();
        let mut hits: Vec<Hit> = Vec::new();
        let mut delivered = 0u64;
        let mut truncated = false;
        let mut examined = 0u64;
        let mut timings = Timings::default();
        let mut seen: std::collections::HashSet<(usize, u32)> = std::collections::HashSet::new();
        let mut limit = (q.k * 4).max(16);
        let mut budget_skips = 0usize;
        'outer: loop {
            let ti = Instant::now();
            // Partitions are searched in parallel (Phase 1.2 H-C1); results are concatenated in
            // partition order, so the merge below sees exactly the sequential candidate order.
            let per: Vec<Result<(Vec<(f32, usize, u32)>, Option<f32>)>> = searchers
                .par_iter()
                .zip(queries.par_iter())
                .enumerate()
                .map(|(pi, (searcher, query))| {
                    let top = searcher.search_with_statistics_provider(query.as_ref(), &TopDocs::with_limit(limit).order_by_score(), &stats)?;
                    // a full page: this partition may hold more documents scoring up to its last score
                    let full = if top.len() == limit { Some(top.last().map(|t| t.0).unwrap_or(f32::NEG_INFINITY)) } else { None };
                    let mut cols: HashMap<u32, tantivy::columnar::Column<u64>> = HashMap::new();
                    let mut out = Vec::with_capacity(top.len());
                    for (score, addr) in top {
                        let col = match cols.get(&addr.segment_ord) {
                            Some(c) => c,
                            None => {
                                let c = searcher.segment_reader(addr.segment_ord).fast_fields().u64("fno")?;
                                cols.entry(addr.segment_ord).or_insert(c)
                            }
                        };
                        let fno = col.first(addr.doc_id).ok_or_else(|| Error::Corrupt("doc without fno".into()))? as u32;
                        out.push((score, pi, fno));
                    }
                    Ok((out, full))
                })
                .collect();
            let mut cands: Vec<(f32, usize, u32)> = Vec::new(); // (score, partition, fno)
            let mut watermark = f32::NEG_INFINITY;
            for r in per {
                let (c, full) = r?;
                if let Some(last) = full {
                    watermark = watermark.max(last);
                }
                cands.extend(c);
            }
            timings.index_us += ti.elapsed().as_micros() as u64;
            // stable: equal scores keep (partition asc = namespace asc, then Tantivy order)
            cands.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            let capped = limit >= 65_536;
            let mut stopped_at_watermark = false;
            for (score, pi, fno) in cands {
                if !(score > watermark) && !capped {
                    stopped_at_watermark = true;
                    break;
                }
                if !seen.insert((pi, fno)) {
                    continue;
                }
                examined += 1;
                let (ns, _) = &parts[pi];
                let side = &sides[pi];
                let tr = Instant::now();
                let mut qq = q.clone();
                qq.ns = ns.clone();
                let cached = if fast { resolve_latest_cached(store, ns, side, fno, epochs[pi], q.prefix.as_deref()) } else { None };
                let (first, also) = match cached {
                    Some(r) => r,
                    None => resolve_slow(store, &qq, side, fno),
                };
                timings.resolve_us += tr.elapsed().as_micros() as u64;
                let Some((o, info)) = first else { continue };
                if q.budget_bytes > 0 && delivered + o.len as u64 > q.budget_bytes as u64 {
                    truncated = true;
                    budget_skips += 1;
                    if q.budget_bytes as u64 - delivered < 256 || budget_skips >= 2 * q.k.max(4) {
                        break 'outer;
                    }
                    continue;
                }
                let tf = Instant::now();
                let text = if q.fetch || q.exact {
                    let b = store.read_fragment(&info, o.off, o.len as u64, side.frag_hash(fno).ok_or_else(|| Error::Corrupt("fragment number out of range".into()))?)?;
                    Some(String::from_utf8_lossy(&b).into_owned())
                } else {
                    None
                };
                timings.fetch_us += tf.elapsed().as_micros() as u64;
                if q.exact && !text.as_deref().is_some_and(|t| t.contains(q.text.as_str())) {
                    continue;
                }
                delivered += o.len as u64;
                hits.push(Hit {
                    score,
                    ns: Some(ns.clone()),
                    key: info.key.clone(),
                    version: o.version,
                    reference: format!("nmm://{}/{}?v={}#bytes={}-{}&root={}", ns, info.key, o.version, o.off, o.off + o.len as u64, info.root.short()),
                    offset: o.off,
                    len: o.len,
                    line: o.line,
                    object_root: info.root.to_hex(),
                    fragment: side.frag_hash(fno).map(|h| h.iter().map(|b| format!("{b:02x}")).collect()).unwrap_or_default(),
                    also_in: also,
                    text: if q.fetch { text } else { None },
                });
                if hits.len() >= q.k {
                    break 'outer;
                }
            }
            if (!stopped_at_watermark && watermark == f32::NEG_INFINITY) || capped {
                break; // every partition exhausted (or the cap was reached and everything consumed)
            }
            limit *= 4;
        }
        timings.total_us = t0.elapsed().as_micros() as u64;
        Ok(SearchResponse {
            query: q.text.clone(),
            ns: q.ns.clone(),
            store_seq,
            index_seq,
            stale: index_seq < store_seq,
            hits,
            delivered_bytes: delivered,
            budget_bytes: q.budget_bytes as u64,
            truncated_by_budget: truncated,
            candidates_examined: examined,
            timings,
        })
    }
}
