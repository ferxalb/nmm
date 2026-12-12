//! The NMM storage engine.
//!
//! # Commit protocol (write acknowledgment semantics)
//! 1. Chunks are hashed (tenant-keyed BLAKE3) and deduplicated against committed chunks and
//!    chunks already staged in the same transaction.
//! 2. New chunks are compressed (in parallel) and appended to a staged segment; full segments are
//!    sealed (footer + fsync) and stored durably with `put_file` while the transaction continues.
//! 3. `commit()` seals the last segment carrying the transaction's catalog records, stores it, and
//!    then publishes `manifest/<seq+1>` with `create_if_absent`.
//! 4. Only after step 3 returns does `commit()` return. That is the acknowledgment.
//!
//! A crash before step 3 leaves only unreferenced (orphan) segments: invisible, reported by
//! `verify`, reclaimable by GC. A crash after step 3 loses nothing: every byte the manifest
//! references was made durable before the manifest itself.
//!
//! # Concurrency
//! Single writer per store (an OS file lock locally; the exclusive manifest create additionally
//! fences any second writer that bypasses the lock). Any number of readers; reads resolve chunk
//! locations under a short read lock and perform I/O without holding it.

use crate::backend::{Backend, LocalBackend};
use crate::chunker::{ChunkParams, StreamChunker};
use crate::codec::{self, Codec};
use crate::hash::{Hash32, IdMap, Keys};
use crate::manifest::{self, Manifest, SegRef};
use crate::record::{self, ChunkRef, PutRecord, Record};
use crate::segment::{self, SegmentWriter};
use crate::{keys, Error, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONFIG_KEY: &str = "NMM-CONFIG.json";

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreConfig {
    pub format: u32,
    /// Hex of the 32-byte tenant key. Chunk identity and dedup are scoped to this key.
    pub tenant_key: String,
    pub chunk: ChunkParams,
    pub zstd_level: i32,
    pub entropy_probe: bool,
    /// Target compressed bytes per segment before rolling to a new one.
    pub segment_target: u64,
    pub created_ms: u64,
    /// Per-namespace overrides of chunking / compression (applies to future writes only).
    #[serde(default)]
    pub policies: BTreeMap<String, NsPolicy>,
    /// Optional on-disk features in use. A binary that does not know a listed feature refuses to open.
    #[serde(default)]
    pub features: Vec<String>,
}

/// Default writer lease; GC's default grace is 3x this.
pub const DEFAULT_LEASE: std::time::Duration = std::time::Duration::from_secs(600);

/// Features this binary can read and write.
pub const KNOWN_FEATURES: &[&str] = &["group-frames"];

/// Per-namespace storage policy. `None` fields inherit the store defaults.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NsPolicy {
    pub chunk: Option<ChunkParams>,
    pub zstd_level: Option<i32>,
    /// Compress consecutive new chunks of the same key directory together, in frames of up to this
    /// many decoded bytes (0/None = independent per-chunk frames). Random access to any chunk then
    /// costs one frame decode (≤ this many bytes) instead of one chunk decode.
    pub group_bytes: Option<u32>,
}

impl Default for StoreConfig {
    fn default() -> Self {
        let key: [u8; 32] = rand::random();
        StoreConfig {
            format: manifest::FORMAT,
            tenant_key: Hash32(key).to_hex(),
            chunk: ChunkParams::DEFAULT,
            zstd_level: 3,
            entropy_probe: true,
            segment_target: 64 << 20,
            created_ms: now_ms(),
            policies: BTreeMap::new(),
            features: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Loc {
    pub seg: u32,
    pub off: u64,
    pub clen: u32,
    pub ulen: u32,
    pub codec: Codec,
    pub inner: u32,
    pub flen: u32,
}

/// One committed version of an object.
#[derive(Debug)]
pub struct ObjectInfo {
    pub ns: String,
    pub key: String,
    pub version: u64,
    pub ts_ms: u64,
    pub size: u64,
    pub root: Hash32,
    pub deleted: bool,
    pub chunks: Arc<[ChunkRef]>,
    /// Start offset of each chunk within the object (prefix sums), for range reads.
    pub starts: Arc<[u64]>,
    pub meta: Vec<(String, String)>,
    /// Manifest sequence that committed this version.
    pub seq: u64,
}

impl ObjectInfo {
    pub fn meta_get(&self, k: &str) -> Option<&str> {
        self.meta.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
    /// Stable, verifiable reference: namespace, key, version and content root.
    pub fn reference(&self) -> String {
        format!("nmm://{}/{}?v={}#root={}", self.ns, self.key, self.version, self.root.short())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Selector {
    Latest,
    Version(u64),
    /// State as of a manifest sequence (snapshot reads).
    AsOfSeq(u64),
    /// State as of a wall-clock time (temporal reads).
    AsOfTime(u64),
}

#[derive(Default)]
struct State {
    manifest: Manifest,
    /// Segment slot table (Phase 1.6): append-only keys; `Loc::seg` indexes it. A merge appends
    /// its outputs and leaves the inputs' slots unreferenced instead of renumbering every later
    /// segment, so it can be installed without rebuilding the catalog.
    segs: Vec<Arc<str>>,
    /// Slot of each manifest segment, in manifest order (`slots.len() == manifest.segments.len()`).
    slots: Vec<u32>,
    chunks: IdMap<Loc>,
    objects: BTreeMap<String, BTreeMap<String, Vec<Arc<ObjectInfo>>>>,
    snapshots: BTreeMap<String, u64>,
    warnings: Vec<String>,
}

impl State {
    fn apply_segment(&mut self, footer: segment::Footer, seq: u64) -> Result<()> {
        let segno = self.segs.len() as u32;
        self.segs.push(Arc::from(segment::segment_key(&footer.id)));
        self.slots.push(segno);
        for e in &footer.entries {
            self.chunks.entry(e.id).or_insert(Loc { seg: segno, off: e.off, clen: e.clen, ulen: e.ulen, codec: e.codec, inner: e.inner, flen: e.flen });
        }
        for r in record::decode(&footer.records)? {
            self.apply_record(r, seq)?;
        }
        Ok(())
    }
    fn apply_record(&mut self, r: Record, seq: u64) -> Result<()> {
        match r {
            Record::Put(p) => {
                let mut starts = Vec::with_capacity(p.chunks.len());
                let mut acc = 0u64;
                for c in p.chunks.iter() {
                    if !self.chunks.contains_key(&c.id) {
                        return Err(Error::corrupt(format!("{}/{} v{} references missing chunk {:?}", p.ns, p.key, p.version, c.id)));
                    }
                    starts.push(acc);
                    acc += c.len as u64;
                }
                let eff_seq = p.orig_seq.unwrap_or(seq);
                let info = ObjectInfo { ns: p.ns, key: p.key, version: p.version, ts_ms: p.ts_ms, size: p.size, root: p.root,
                    deleted: false, chunks: p.chunks, starts: starts.into(), meta: p.meta, seq: eff_seq };
                self.objects.entry(info.ns.clone()).or_default().entry(info.key.clone()).or_default().push(Arc::new(info));
            }
            Record::Delete { ns, key, version, ts_ms, orig_seq } => {
                let eff_seq = orig_seq.unwrap_or(seq);
                let info = ObjectInfo { ns: ns.clone(), key: key.clone(), version, ts_ms, size: 0, root: Hash32::default(), deleted: true,
                    chunks: Arc::from(Vec::new()), starts: Arc::from(Vec::new()), meta: Vec::new(), seq: eff_seq };
                self.objects.entry(ns).or_default().entry(key).or_default().push(Arc::new(info));
            }
            Record::Snapshot { name, seq: s, .. } => {
                self.snapshots.insert(name, s);
            }
        }
        Ok(())
    }
    /// Slots no manifest segment uses any more (left behind by installed merges).
    fn stale_slots(&self) -> usize {
        self.segs.len() - self.slots.len()
    }
    /// Too many stale slots: the next refresh rebuilds the catalog compactly.
    fn needs_compaction(&self) -> bool {
        self.stale_slots() > 4096usize.max(2 * self.slots.len())
    }
    fn latest_version(&self, ns: &str, key: &str) -> u64 {
        self.objects.get(ns).and_then(|m| m.get(key)).and_then(|v| v.last()).map(|o| o.version).unwrap_or(0)
    }
}

fn select(versions: &[Arc<ObjectInfo>], sel: Selector) -> Option<&Arc<ObjectInfo>> {
    match sel {
        Selector::Latest => versions.last(),
        Selector::Version(v) => versions.iter().find(|o| o.version == v),
        Selector::AsOfSeq(s) => versions.iter().rev().find(|o| o.seq <= s),
        Selector::AsOfTime(t) => versions.iter().rev().find(|o| o.ts_ms <= t),
    }
}

pub struct Store {
    backend: Arc<dyn Backend>,
    cfg: StoreConfig,
    keys: Keys,
    state: RwLock<State>,
    writer_lock: Mutex<Option<File>>,
    pub verify_reads: bool,
    writer_id: String,
    /// Max time between a transaction's first segment upload and its commit. A transaction that
    /// exceeds it refuses to commit, which is what makes `gc` grace periods safe.
    lease: std::time::Duration,
    /// Phase 1.5 (R-5): a publication whose outcome is unknown. While set, the store refuses to
    /// publish anything else; `reconcile` resolves it against authoritative state.
    pending: Mutex<Option<Pending>>,
    /// Per-instance counter for operation ids.
    ops: AtomicU64,
    recon: ReconcileCounters,
    /// Segment ids covered by the newest catalog checkpoint this instance wrote or loaded
    /// (Phase 1.6, C4): what [`Store::checkpoint_uncovered`] measures against.
    ckpt_cover: Mutex<Vec<String>>,
}

/// A publication whose outcome is not yet known (Phase 1.5, R-5).
#[derive(Clone)]
struct Pending {
    seq: u64,
    op: String,
    /// The exact manifest bytes, so a re-driven create is identical to the first attempt.
    bytes: Vec<u8>,
    first_upload: Option<std::time::Instant>,
    /// The create is known to have succeeded; only the GC-fence check is outstanding.
    published: bool,
}

/// Result of one publication attempt, after reconciliation.
enum Publication {
    Committed,
    Aborted(String),
    /// Published and visible, but its durability could not be proven (a failed fsync). Not
    /// pending: the store adopts the published state, and every later acknowledged manifest
    /// re-references the same segments, so nothing acknowledged depends on it.
    Unproven(String),
    /// Unknown: the store keeps it pending.
    Unknown(String),
}

#[derive(Default)]
struct ReconcileCounters {
    ambiguous: AtomicU64,
    committed: AtomicU64,
    aborted: AtomicU64,
    unproven: AtomicU64,
    unknown: AtomicU64,
    redrives: AtomicU64,
}

/// Counters of commit reconciliation (Phase 1.5, R-5), for `/metrics`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ReconcileStats {
    /// Publications whose create or fence check returned an error.
    pub ambiguous: u64,
    /// ... resolved as committed (the caller got success).
    pub committed: u64,
    /// ... resolved as aborted (nothing published).
    pub aborted: u64,
    /// ... published but with a failed durability barrier (reported indeterminate).
    pub unproven: u64,
    /// ... left unknown at least once (pending).
    pub unknown: u64,
    /// Identical conditional creates re-driven (object stores only).
    pub redrives: u64,
    /// Sequence number of the publication still pending, if any.
    pub pending_seq: Option<u64>,
}

const CKPT_MAGIC: &[u8; 8] = b"NMMCKPT1";
fn ckpt_key(seq: u64) -> String {
    format!("ckpt/{seq:020}.nck")
}

#[derive(Clone, Debug)]
pub struct GcOptions {
    /// Minimum age of an orphan before deletion. Must exceed the writer lease plus clock skew.
    pub grace: std::time::Duration,
    pub keep_manifests: usize,
    pub keep_checkpoints: usize,
    pub dry_run: bool,
    /// Phase 1.5 (R-9): bounded reclamation. At most this many segments plus manifests are
    /// deleted per call (0 = unlimited). Manifests are deleted oldest first and the GC boundary
    /// is set to the highest one actually deleted, so the stale-writer fence stays exact.
    pub max_deletes: usize,
}
impl Default for GcOptions {
    fn default() -> Self {
        GcOptions { grace: DEFAULT_LEASE * 3, keep_manifests: 16, keep_checkpoints: 2, dry_run: false, max_deletes: 0 }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct GcReport {
    pub orphan_segments_deleted: u64,
    pub orphan_bytes: u64,
    pub young_orphans_kept: u64,
    pub unknown_age_kept: u64,
    pub manifests_deleted: u64,
    pub checkpoints_deleted: u64,
    pub expired_pins_deleted: u64,
    /// Deletions left for a later call because of `max_deletes`.
    pub deferred: u64,
    pub errors: Vec<String>,
}

/// Durable reader/snapshot pin preventing GC from deleting segments or manifests reachable from `seq`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinInfo {
    pub id: String,
    pub seq: u64,
    /// Unix ms when this pin expires (0 = never expires until explicitly unpinned).
    pub expires_ms: u64,
    pub label: String,
}

fn pin_key(id: &str) -> String {
    format!("pin/{id}.json")
}

/// Policy for retention-aware version compaction.
///
/// Safety invariants:
/// - Any object version visible at any named snapshot or any active unexpired pin is ALWAYS retained.
/// - Superseded segments are NOT deleted by compaction itself; they become unreferenced in the new
///   manifest so concurrent readers finish safely, and `gc()` reclaims them after the grace period.
#[derive(Clone, Debug)]
pub struct CompactOptions {
    /// Keep at least the latest N versions per `(ns, key)`. `None` keeps all versions.
    pub keep_versions: Option<usize>,
    /// Keep all versions with `ts_ms >= keep_since_ms`.
    pub keep_since_ms: Option<u64>,
    /// If true, drop tombstones for deleted keys that are not needed by any snapshot or active pin.
    pub prune_deleted: bool,
    /// Conditional compaction threshold (Borg-style): segments without pruned catalog records whose
    /// dead-byte fraction is below `min_sparsity` are kept untouched (0.0 = rewrite all eligible).
    pub min_sparsity: f64,
    pub dry_run: bool,
}

impl Default for CompactOptions {
    fn default() -> Self {
        CompactOptions {
            keep_versions: Some(1),
            keep_since_ms: None,
            prune_deleted: false,
            min_sparsity: 0.25,
            dry_run: false,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct CompactReport {
    pub manifest_seq: u64,
    pub segments_before: u64,
    pub segments_after: u64,
    pub segments_kept: u64,
    pub segments_rewritten: u64,
    pub versions_before: u64,
    pub versions_after: u64,
    pub versions_pruned: u64,
    pub chunks_before: u64,
    pub chunks_after: u64,
    pub chunks_reclaimed: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub dry_run: bool,
}

/// Result of [`Store::merge_segments`].
#[derive(Debug, Default, Clone, Serialize)]
pub struct MergeReport {
    pub manifest_seq: u64,
    pub segments_before: u64,
    pub segments_after: u64,
    pub groups: u64,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub dry_run: bool,
    /// Prepared groups dropped at publication because their inputs were no longer a contiguous
    /// run of the current manifest (Phase 1.6, split-phase merge).
    pub stale_groups: u64,
}

/// An immutable merge plan (Phase 1.6): each group is a run of adjacent segments of the manifest
/// `base_seq`, recorded by identity, not by position.
#[derive(Debug, Clone)]
pub struct MergePlan {
    pub base_seq: u64,
    pub segments_before: u64,
    pub groups: Vec<Vec<SegRef>>,
}

impl MergePlan {
    pub fn input_bytes(&self) -> u64 {
        self.groups.iter().flatten().map(|r| r.bytes).sum()
    }
    pub fn report(&self) -> MergeReport {
        MergeReport {
            manifest_seq: self.base_seq,
            segments_before: self.segments_before,
            segments_after: self.segments_before - self.groups.iter().map(|g| g.len() as u64 - 1).sum::<u64>(),
            groups: self.groups.len() as u64,
            input_bytes: self.input_bytes(),
            dry_run: true,
            ..Default::default()
        }
    }
}

/// Output segments of a [`MergePlan`], uploaded but not yet referenced by any manifest.
pub struct PreparedMerge {
    plan: MergePlan,
    outputs: Vec<(SegRef, segment::Footer)>,
    first_upload: Option<std::time::Instant>,
}

impl PreparedMerge {
    pub fn plan(&self) -> &MergePlan {
        &self.plan
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct PutStats {
    pub version: u64,
    /// True if the content and metadata equal the latest version: no new version was created
    /// (puts are idempotent, so client retries are safe).
    pub unchanged: bool,
    pub size: u64,
    pub chunks: u64,
    pub new_chunks: u64,
    pub new_bytes: u64,
    pub stored_bytes: u64,
    pub root: String,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct CommitInfo {
    pub seq: u64,
    pub segments_written: u64,
    pub segment_bytes: u64,
    pub records: u64,
}

impl Store {
    /// Create a new store. Fails if one already exists at the location.
    pub fn init_local(root: &Path, cfg: StoreConfig) -> Result<Store> {
        cfg.chunk.validate()?;
        let b = LocalBackend::open(root)?;
        Self::init(Arc::new(b), cfg)
    }

    pub fn init(backend: Arc<dyn Backend>, cfg: StoreConfig) -> Result<Store> {
        let cfg_bytes = serde_json::to_vec_pretty(&cfg).unwrap();
        if !backend.create_if_absent(CONFIG_KEY, &cfg_bytes)? {
            return Err(Error::AlreadyExists(backend.describe()));
        }
        let m0 = Manifest { format: manifest::FORMAT, seq: 0, ts_ms: now_ms(), writer: "init".into(), segments: vec![], op: String::new() };
        backend.create_if_absent(&manifest::manifest_key(0), &manifest::encode(&m0))?;
        Self::open(backend)
    }

    pub fn open_local(root: &Path) -> Result<Store> {
        if !root.join(CONFIG_KEY).exists() {
            return Err(Error::NotFound(format!("no nmm store at {} (run `nmm init`)", root.display())));
        }
        Self::open(Arc::new(LocalBackend::open(root)?))
    }

    /// Open a store for writing: takes an exclusive OS lock (local backend only).
    pub fn open_local_writer(root: &Path) -> Result<Store> {
        let s = Self::open_local(root)?;
        let f = File::options().create(true).truncate(false).write(true).open(root.join("LOCK"))?;
        match f.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Conflict("another writer holds the store lock".into())),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        *s.writer_lock.lock().unwrap() = Some(f);
        // Remove staging leftovers of crashed writers (never referenced by a manifest).
        if let Ok(rd) = std::fs::read_dir(root.join("tmp")) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(s)
    }

    pub fn open(backend: Arc<dyn Backend>) -> Result<Store> {
        let s = Self::open_unloaded(backend)?;
        s.refresh()?;
        Ok(s)
    }

    /// Config and keys only; the catalog is not loaded.
    fn open_unloaded(backend: Arc<dyn Backend>) -> Result<Store> {
        let cfg: StoreConfig = serde_json::from_slice(&backend.get(CONFIG_KEY)?).map_err(|e| Error::corrupt(format!("config: {e}")))?;
        if cfg.format != manifest::FORMAT {
            return Err(Error::corrupt(format!("unsupported store format {}", cfg.format)));
        }
        cfg.chunk.validate()?;
        for f in &cfg.features {
            if !KNOWN_FEATURES.contains(&f.as_str()) {
                return Err(Error::corrupt(format!("store uses feature '{f}' unknown to this binary")));
            }
        }
        for p in cfg.policies.values() {
            if let Some(c) = &p.chunk { c.validate()?; }
            if p.group_bytes.map(|g| g as usize > codec::MAX_FRAME).unwrap_or(false) {
                return Err(Error::invalid("group_bytes exceeds MAX_FRAME"));
            }
        }
        let tk = Hash32::from_hex(&cfg.tenant_key).ok_or_else(|| Error::corrupt("bad tenant key"))?;
        let s = Store {
            backend,
            keys: Keys::from_tenant_key(&tk.0),
            cfg,
            state: RwLock::new(State::default()),
            writer_lock: Mutex::new(None),
            verify_reads: true,
            writer_id: format!("{}-{:08x}", std::process::id(), rand::random::<u32>()),
            lease: DEFAULT_LEASE,
            pending: Mutex::new(None),
            ops: AtomicU64::new(0),
            recon: ReconcileCounters::default(),
            ckpt_cover: Mutex::new(Vec::new()),
        };
        Ok(s)
    }

    /// Read-only reference scan for a store that may not open (Phase 1 closure, D1).
    ///
    /// `open` stops at the first record that references a chunk no earlier or same segment
    /// holds, so it names only one affected object. This scan applies the newest valid manifest
    /// segment by segment, exactly as `open` does but without a checkpoint, and reports
    /// **every** such reference. It writes nothing.
    pub fn scan_references(backend: Arc<dyn Backend>) -> Result<ReferenceScan> {
        let s = Self::open_unloaded(backend)?;
        let (m, _) = manifest::load_latest(&*s.backend)?;
        let mut known = crate::hash::IdSet::default();
        let mut out = ReferenceScan { manifest_seq: m.seq, segments: m.segments.len() as u64, ..Default::default() };
        for r in &m.segments {
            let key = segment::segment_key(&r.id);
            let f = match s.read_footer(&key, &r.id) {
                Ok(f) => f,
                Err(e) => {
                    out.unreadable_segments.push(format!("{key}: {e}"));
                    continue;
                }
            };
            for e in &f.entries {
                known.insert(e.id);
            }
            for rec in record::decode(&f.records)? {
                if let Record::Put(p) = rec {
                    out.put_records += 1;
                    let missing = p.chunks.iter().filter(|c| !known.contains(&c.id)).count() as u64;
                    if missing > 0 {
                        out.dangling.push(DanglingRef { ns: p.ns, key: p.key, version: p.version, seq: p.orig_seq.unwrap_or(r.seq), missing_chunks: missing, chunks: p.chunks.len() as u64 });
                    }
                }
            }
        }
        Ok(out)
    }

    /// Effective (chunking, zstd level, group bytes) for a namespace.
    pub fn policy(&self, ns: &str) -> (ChunkParams, i32, u32) {
        let p = self.cfg.policies.get(ns);
        (p.and_then(|p| p.chunk).unwrap_or(self.cfg.chunk), p.and_then(|p| p.zstd_level).unwrap_or(self.cfg.zstd_level), p.and_then(|p| p.group_bytes).unwrap_or(0))
    }

    /// Persist a namespace policy (atomic replace of the config object). Takes effect for stores
    /// opened afterwards; chunk identity does not depend on chunking, so existing data stays valid.
    pub fn set_policy(root: &Path, ns: &str, policy: NsPolicy) -> Result<()> {
        keys::validate_ns(ns)?;
        let b = LocalBackend::open(root)?;
        let mut cfg: StoreConfig = serde_json::from_slice(&b.get(CONFIG_KEY)?).map_err(|e| Error::corrupt(format!("config: {e}")))?;
        if policy.group_bytes.unwrap_or(0) > 0 && !cfg.features.iter().any(|f| f == "group-frames") {
            cfg.features.push("group-frames".into());
        }
        cfg.policies.insert(ns.to_string(), policy);
        let tmp = b.staging_dir().join(format!("config-{}.tmp", rand::random::<u64>()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&cfg).unwrap())?;
        std::fs::File::open(&tmp)?.sync_all()?;
        b.put_file(CONFIG_KEY, &tmp)
    }

    pub fn config(&self) -> &StoreConfig {
        &self.cfg
    }
    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.backend
    }
    pub fn seq(&self) -> u64 {
        self.state.read().unwrap().manifest.seq
    }
    pub fn warnings(&self) -> Vec<String> {
        self.state.read().unwrap().warnings.clone()
    }

    fn read_footer(&self, key: &str, id: &str) -> Result<segment::Footer> {
        let f = self.read_footer_raw(key)?;
        segment::parse_footer(&f, Some(id)).map_err(|e| Error::corrupt(format!("{key}: {e}")))
    }

    fn read_footer_raw(&self, key: &str) -> Result<Vec<u8>> {
        let len = self.backend.size(key)?;
        if len < segment::TRAILER_LEN + 8 {
            return Err(Error::corrupt(format!("{key}: too short")));
        }
        let mut t = vec![0u8; segment::TRAILER_LEN as usize];
        self.backend.read_at(key, len - segment::TRAILER_LEN, &mut t)?;
        let (eo, flen) = segment::parse_trailer(&t, len)?;
        let mut f = vec![0u8; flen as usize];
        self.backend.read_at(key, eo, &mut f)?;
        Ok(f)
    }

    /// Load manifests newer than the current state (readers call this to observe new commits and
    /// compactions). Append-only commits apply incrementally; compacted manifests rebuild state
    /// cleanly (using a checkpoint when available) and swap atomically.
    pub fn refresh(&self) -> Result<bool> {
        // Phase 1.5: refresh is monotonic and re-validated under the write lock. The state read
        // below can be overtaken by a commit installed on another thread; installing an older
        // manifest, or applying the same segments twice, would corrupt the in-memory catalog.
        loop {
            if let Some(r) = self.refresh_once()? {
                return Ok(r);
            }
        }
    }

    /// One refresh attempt; `None` if the in-memory state moved under it and it must be retried.
    fn refresh_once(&self) -> Result<Option<bool>> {
        use crate::iostat::{timed, Phase};
        let t_man = std::time::Instant::now();
        let (m, skipped) = manifest::load_latest(&*self.backend)?;
        timed(Phase::RefreshManifest, t_man.elapsed().as_micros() as u64);
        let (cur, have, prefix_matches) = {
            let st = self.state.read().unwrap();
            let have = st.slots.len();
            let matches = m.segments.len() >= have
                && st.manifest.segments.iter().zip(&m.segments).all(|(a, b)| a.id == b.id)
                && !st.needs_compaction();
            (st.manifest.seq, have, matches)
        };
        if m.seq == cur && have == m.segments.len() && prefix_matches && cur != 0 {
            return Ok(Some(false));
        }
        if m.seq < cur {
            // Never move the visible state backwards (a listing that predates a commit this
            // process already installed, or an unreadable newest manifest).
            return Ok(Some(false));
        }
        let full_reload = have == 0 || !prefix_matches;
        let mut ckpt_note = None;
        let mut pre: Vec<(segment::Footer, u64)> = Vec::new();
        if full_reload && !m.segments.is_empty() {
            let t_ck = std::time::Instant::now();
            match self.load_checkpoint(&m) {
                Ok(v) => pre = v,
                Err(e) => ckpt_note = Some(format!("checkpoint ignored, scanning segment footers: {e}")),
            }
            timed(Phase::RefreshCkpt, t_ck.elapsed().as_micros() as u64);
        }
        let start = if full_reload { pre.len() } else { have };
        let new: Vec<&SegRef> = m.segments[start..].iter().collect();
        let mut footers: Vec<Result<(segment::Footer, u64)>> = pre.into_iter().map(Ok).collect();
        let t_ft = std::time::Instant::now();
        footers.extend(new.par_iter().map(|r| self.read_footer(&segment::segment_key(&r.id), &r.id).map(|f| (f, r.seq))).collect::<Vec<_>>());
        timed(Phase::RefreshFooters, t_ft.elapsed().as_micros() as u64);
        let t_build = std::time::Instant::now();
        let warnings: Vec<String> = skipped.into_iter().map(|s| format!("ignored invalid manifest {s}")).chain(ckpt_note).collect();
        if full_reload {
            let mut next = State::default();
            for f in footers {
                let (f, seq) = f?;
                next.apply_segment(f, seq)?;
            }
            next.warnings = warnings;
            next.manifest = m;
            let mut st = self.state.write().unwrap();
            if st.manifest.seq > next.manifest.seq {
                return Ok(Some(false));
            }
            *st = next;
            drop(st);
            timed(Phase::RefreshBuild, t_build.elapsed().as_micros() as u64);
        } else {
            let mut st = self.state.write().unwrap();
            if st.manifest.seq != cur || st.slots.len() != have {
                if st.manifest.seq >= m.seq {
                    return Ok(Some(false));
                }
                return Ok(None);
            }
            for f in footers {
                let (f, seq) = f?;
                st.apply_segment(f, seq)?;
            }
            st.warnings = warnings;
            st.manifest = m;
        }
        Ok(Some(true))
    }

    // ---------------------------------------------------------------- checkpoints, pins, compaction and GC

    // ---------------------------------------------------------------- publication and reconciliation (Phase 1.5, R-5)

    fn next_op(&self) -> String {
        format!("{}/{}/{:016x}", self.writer_id, self.ops.fetch_add(1, Ordering::Relaxed), rand::random::<u64>())
    }

    /// Publish `m` (its `seq` must be the next sequence number) and decide the outcome.
    ///
    /// Returns `Ok` only if the manifest is published, durable and not behind the GC boundary.
    /// Otherwise the error is `Aborted` (nothing published, ever) or `Indeterminate`. Any other
    /// error type is impossible after the create was attempted.
    fn publish(&self, m: &mut Manifest, first_upload: Option<std::time::Instant>) -> Result<()> {
        m.op = self.next_op();
        let key = manifest::manifest_key(m.seq);
        let bytes = manifest::encode(m);
        let mut p = Pending { seq: m.seq, op: m.op.clone(), bytes, first_upload, published: false };
        let before = self.recon.ambiguous.load(Ordering::Relaxed);
        crate::iostat::wrote(crate::iostat::Cat::Manifest, p.bytes.len() as u64, true);
        let out = match self.backend.create_if_absent(&key, &p.bytes) {
            Ok(true) => {
                p.published = true;
                self.confirm_fence(&p)
            }
            // The key existed before our request: EEXIST locally, and on S3 a non-ambiguous 412
            // or a write-id read-back (`S3Backend::create_if_absent`). It is not ours, and keys
            // are immutable, so ours can never land there.
            Ok(false) => Publication::Aborted(format!("manifest {} already exists: another writer committed concurrently", p.seq)),
            Err(e) => {
                self.recon.ambiguous.fetch_add(1, Ordering::Relaxed);
                self.reconcile_publication(&mut p, Some(e))
            }
        };
        // Ambiguous if the create or a fence read returned an error on the way.
        let ambiguous = self.recon.ambiguous.load(Ordering::Relaxed) != before;
        self.settle(out, p, ambiguous)
    }

    /// Observe `manifest/<seq>` for the pending operation.
    fn observe(&self, p: &Pending) -> crate::outcome::Observed {
        use crate::outcome::Observed;
        match self.backend.get(&manifest::manifest_key(p.seq)) {
            Ok(b) => match manifest::decode(&b) {
                Ok(m) if m.seq == p.seq && m.op == p.op => Observed::Ours,
                Ok(m) if m.seq == p.seq => Observed::Theirs,
                Ok(m) => Observed::Unreadable(format!("holds seq {}", m.seq)),
                Err(e) => Observed::Unreadable(e.to_string()),
            },
            Err(Error::NotFound(_)) => Observed::Absent,
            Err(e) => Observed::ReadFailed(e.to_string()),
        }
    }

    /// Decide the outcome of a create that did not return `Ok(true)`.
    fn reconcile_publication(&self, p: &mut Pending, err: Option<Error>) -> Publication {
        use crate::outcome::{decide, Decision};
        // A failed fsync after the link: published, but durability is unproven, and a retried
        // fsync would not prove it (see `Error::Sync`). Never upgraded to success.
        if let Some(Error::Sync(e)) = &err {
            return match self.observe(p) {
                crate::outcome::Observed::Ours => Publication::Unproven(format!("manifest {} published but its durability barrier failed: {e}", p.seq)),
                crate::outcome::Observed::Theirs => Publication::Aborted("another operation published this sequence number".into()),
                o => Publication::Unknown(format!("durability barrier failed ({e}); manifest state: {o:?}")),
            };
        }
        let settles = self.backend.create_settles_on_return();
        let mut redriven = false;
        loop {
            let lease_ok = p.first_upload.map(|t| t.elapsed() <= self.lease).unwrap_or(true);
            let obs = self.observe(p);
            match decide(&obs, settles, lease_ok, redriven) {
                Decision::Published => {
                    if let Err(e) = self.backend.sync_key(&manifest::manifest_key(p.seq)) {
                        return Publication::Unproven(format!("manifest {} published; making it durable failed: {e}", p.seq));
                    }
                    p.published = true;
                    return self.confirm_fence(p);
                }
                Decision::Aborted(why) => return Publication::Aborted(format!("manifest {}: {why}", p.seq)),
                Decision::Unknown(why) => return Publication::Unknown(format!("manifest {}: {why}", p.seq)),
                Decision::Redrive => {
                    redriven = true;
                    self.recon.redrives.fetch_add(1, Ordering::Relaxed);
                    // The identical conditional create. `Ok(false)` and errors fall through to
                    // the next observation.
                    if let Ok(true) = self.backend.create_if_absent(&manifest::manifest_key(p.seq), &p.bytes) {
                        p.published = true;
                        return self.confirm_fence(p);
                    }
                }
            }
        }
    }

    /// The SlateDB RFC 0026 fence for a published manifest: it counts only if the GC boundary,
    /// read after the create, is below it. The read is idempotent, so it is retried.
    fn confirm_fence(&self, p: &Pending) -> Publication {
        let mut last = String::new();
        for attempt in 0..3 {
            if attempt == 1 {
                self.recon.ambiguous.fetch_add(1, Ordering::Relaxed);
            }
            let r = crate::fault::hit("store.commit.after_manifest").map_err(Error::from).and_then(|_| self.gc_boundary());
            match r {
                Ok(Some(b)) if p.seq <= b => {
                    // GC deleted manifests at or beyond this seq: this writer was stale. Newer
                    // manifests exist, so readers never select this one, and none of them
                    // references its segments.
                    return Publication::Aborted(format!("manifest {} is at or behind the GC boundary {b}: this writer was stale; not acknowledged", p.seq));
                }
                Ok(_) => return Publication::Committed,
                Err(e) => last = e.to_string(),
            }
        }
        Publication::Unknown(format!("manifest {} published; cannot read the GC boundary: {last}", p.seq))
    }

    fn settle(&self, out: Publication, p: Pending, ambiguous: bool) -> Result<()> {
        match out {
            Publication::Committed => {
                if ambiguous {
                    self.recon.committed.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            }
            Publication::Aborted(why) => {
                self.recon.aborted.fetch_add(1, Ordering::Relaxed);
                // Adopt whatever is published (usually another writer's commit), so the next
                // commit is based on it instead of conflicting.
                let _ = self.refresh();
                Err(Error::Aborted(why))
            }
            Publication::Unproven(why) => {
                self.recon.unproven.fetch_add(1, Ordering::Relaxed);
                let _ = self.refresh();
                Err(Error::Indeterminate(format!("{why}; the store continues from the published state")))
            }
            Publication::Unknown(why) => {
                self.recon.unknown.fetch_add(1, Ordering::Relaxed);
                *self.pending.lock().unwrap() = Some(p);
                Err(Error::Indeterminate(format!("{why}; further commits are refused until it is reconciled")))
            }
        }
    }

    /// Resolve a pending publication against authoritative state (Phase 1.5, R-5).
    ///
    /// `Ok` if nothing is pending, or once the pending operation is known to be committed,
    /// aborted or published-unproven. The store's state then equals the published state.
    /// `Err(Indeterminate)` while the outcome is still unknown. `begin` calls this first.
    pub fn reconcile(&self) -> Result<()> {
        let mut g = self.pending.lock().unwrap();
        let Some(mut p) = g.clone() else { return Ok(()) };
        let out = if p.published { self.confirm_fence(&p) } else { self.reconcile_publication(&mut p, None) };
        match out {
            Publication::Unknown(why) => {
                *g = Some(p);
                Err(Error::Indeterminate(format!("{why}; further commits are refused until it is reconciled")))
            }
            out => {
                match out {
                    Publication::Committed => self.recon.committed.fetch_add(1, Ordering::Relaxed),
                    Publication::Aborted(_) => self.recon.aborted.fetch_add(1, Ordering::Relaxed),
                    _ => self.recon.unproven.fetch_add(1, Ordering::Relaxed),
                };
                *g = None;
                drop(g);
                self.refresh()?;
                Ok(())
            }
        }
    }

    /// Reconciliation counters and the pending sequence number, if any.
    pub fn reconcile_stats(&self) -> ReconcileStats {
        let c = &self.recon;
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        ReconcileStats {
            ambiguous: g(&c.ambiguous),
            committed: g(&c.committed),
            aborted: g(&c.aborted),
            unproven: g(&c.unproven),
            unknown: g(&c.unknown),
            redrives: g(&c.redrives),
            pending_seq: self.pending.lock().unwrap().as_ref().map(|p| p.seq),
        }
    }

    fn gc_boundary(&self) -> Result<Option<u64>> {
        Ok(self.backend.list("gc/")?.iter().filter_map(|k| k.strip_prefix("gc/boundary-")?.parse::<u64>().ok()).max())
    }

    pub fn set_writer_lease(&mut self, lease: std::time::Duration) {
        self.lease = lease;
    }

    /// Pin the current manifest sequence so GC and compaction retain every segment and version
    /// reachable at `seq` until `ttl` elapses (`None` = no expiry until `unpin`).
    pub fn pin_snapshot(&self, label: &str, ttl: Option<std::time::Duration>) -> Result<PinInfo> {
        let seq = self.seq();
        let id = format!("{}-{:016x}", std::process::id(), rand::random::<u64>());
        let expires_ms = ttl.map(|d| now_ms().saturating_add(d.as_millis() as u64)).unwrap_or(0);
        let pin = PinInfo { id: id.clone(), seq, expires_ms, label: label.to_string() };
        let bytes = serde_json::to_vec(&pin).unwrap();
        crate::iostat::wrote(crate::iostat::Cat::PinBoundary, bytes.len() as u64, true);
        self.backend.create_if_absent(&pin_key(&id), &bytes)?;
        Ok(pin)
    }

    pub fn unpin(&self, id: &str) -> Result<()> {
        self.backend.delete(&pin_key(id))
    }

    /// All currently active (unexpired) pins on the backend.
    pub fn active_pins(&self) -> Result<Vec<PinInfo>> {
        let now = now_ms();
        let mut out = Vec::new();
        for k in self.backend.list("pin/")? {
            if let Ok(b) = self.backend.get(&k) {
                if let Ok(p) = serde_json::from_slice::<PinInfo>(&b) {
                    if p.expires_ms == 0 || p.expires_ms > now {
                        out.push(p);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Write a catalog checkpoint for the current manifest: every segment footer in one object, so
    /// that opening costs one read instead of two per segment. Derived state: safe to delete, and
    /// ignored (with a warning) if it does not match the manifest.
    pub fn checkpoint(&self) -> Result<u64> {
        crate::iostat::time(crate::iostat::Phase::CatalogCkpt, || self.checkpoint_inner())
    }

    fn checkpoint_inner(&self) -> Result<u64> {
        let m = self.state.read().unwrap().manifest.clone();
        let footers: Vec<Result<Vec<u8>>> = m.segments.par_iter().map(|r| self.read_footer_raw(&segment::segment_key(&r.id))).collect();
        let mut body = Vec::new();
        body.extend_from_slice(CKPT_MAGIC);
        body.extend_from_slice(&m.seq.to_le_bytes());
        body.extend_from_slice(&(m.segments.len() as u32).to_le_bytes());
        for (r, f) in m.segments.iter().zip(footers) {
            let f = f?;
            body.push(r.id.len() as u8);
            body.extend_from_slice(r.id.as_bytes());
            body.extend_from_slice(&r.seq.to_le_bytes());
            body.extend_from_slice(&(f.len() as u64).to_le_bytes());
            body.extend_from_slice(&f);
        }
        let sum = blake3::hash(&body);
        body.extend_from_slice(sum.as_bytes());
        // create_if_absent: a checkpoint for a given seq is immutable; an existing one is equally valid.
        crate::iostat::wrote(crate::iostat::Cat::CatalogCkpt, body.len() as u64, true);
        self.backend.create_if_absent(&ckpt_key(m.seq), &body)?;
        *self.ckpt_cover.lock().unwrap() = m.segments.iter().map(|r| r.id.clone()).collect();
        Ok(m.seq)
    }

    /// Manifest segments not covered by the newest known checkpoint (Phase 1.6, C4): the segment
    /// footers a reopen would read beyond the checkpoint's longest valid prefix. In memory only.
    pub fn checkpoint_uncovered(&self) -> usize {
        let cover = self.ckpt_cover.lock().unwrap();
        let st = self.state.read().unwrap();
        let p = st.manifest.segments.iter().zip(cover.iter()).take_while(|(a, b)| &a.id == *b).count();
        st.manifest.segments.len() - p
    }

    fn load_checkpoint(&self, m: &Manifest) -> Result<Vec<(segment::Footer, u64)>> {
        let mut best: Option<u64> = None;
        for k in self.backend.list("ckpt/")? {
            if let Some(sq) = k.strip_prefix("ckpt/").and_then(|x| x.strip_suffix(".nck")).and_then(|x| x.parse::<u64>().ok()) {
                if sq <= m.seq && best.map(|b| sq > b).unwrap_or(true) {
                    best = Some(sq);
                }
            }
        }
        let seq = best.ok_or_else(|| Error::NotFound("no checkpoint".into()))?;
        let b = self.backend.get(&ckpt_key(seq))?;
        if b.len() < CKPT_MAGIC.len() + 12 + 32 || &b[..8] != CKPT_MAGIC {
            return Err(Error::corrupt("bad checkpoint header"));
        }
        let (body, sum) = b.split_at(b.len() - 32);
        if blake3::hash(body).as_bytes() != sum {
            return Err(Error::corrupt("checkpoint checksum mismatch"));
        }
        let mut d = crate::enc::Dec::new(&body[8..]);
        let cseq = d.u64()?;
        let n = d.u32()? as usize;
        if cseq != seq {
            return Err(Error::corrupt("checkpoint sequence does not match its key"));
        }
        // Phase 1.6 (R-21): use the longest prefix of the checkpoint that matches the manifest.
        // A merge replaces a run of segments, so after it the checkpoint still covers every
        // segment before the first merged one; the rest is read from segment footers.
        let mut raw: Vec<(String, u64, Vec<u8>)> = Vec::with_capacity(n.min(m.segments.len()));
        for i in 0..n {
            let l = d.u8()? as usize;
            let id = String::from_utf8(d.take(l)?.to_vec()).map_err(|_| Error::corrupt("checkpoint id"))?;
            let sseq = d.u64()?;
            let fl = d.u64()? as usize;
            let f = d.take(fl)?.to_vec();
            if i >= m.segments.len() || id != m.segments[i].id || sseq != m.segments[i].seq {
                break;
            }
            raw.push((id, sseq, f));
        }
        *self.ckpt_cover.lock().unwrap() = raw.iter().map(|r| r.0.clone()).collect();
        raw.into_par_iter().map(|(id, sseq, f)| segment::parse_footer(&f, Some(&id)).map(|ft| (ft, sseq))).collect()
    }

    /// Retention-aware version compaction and safe segment consolidation.
    ///
    /// Retains every object version required by:
    /// 1. Any named snapshot (`snapshots`) or active unexpired reader pin (`pin/`),
    /// 2. `opts.keep_versions` (latest N versions per key),
    /// 3. `opts.keep_since_ms` (versions newer than timestamp).
    ///
    /// Live chunks from sparse segments are copied verbatim (zero re-compression for Raw/Zstd and
    /// fully-live ZstdGroup frames; partially-live ZstdGroup frames decode once and re-pack only
    /// live members). Superseded segments are omitted from the new manifest and left for `gc()`
    /// to delete after the grace period, so active readers are never disrupted.
    pub fn compact(&self, opts: &CompactOptions) -> Result<CompactReport> {
        use std::collections::HashSet;
        self.reconcile()?;
        self.refresh()?;
        let pins = self.active_pins()?;
        let (base_manifest, protected_seqs, retained_records, snapshots_list, live_chunks, versions_before, versions_after, chunks_before) = {
            let st = self.state.read().unwrap();
            let mut protected: Vec<u64> = st.snapshots.values().copied().collect();
            for p in &pins {
                protected.push(p.seq);
            }
            protected.sort_unstable();
            protected.dedup();

            let mut v_before = 0u64;
            let mut v_after = 0u64;
            // live chunk -> zstd level to use if compaction must re-encode it: the highest level among
            // the namespace policies of the retained objects referencing it (chunk ids are not
            // namespace-scoped). Phase 1.2: re-encoding used the store default level (B-C1).
            let mut live_chunks: HashMap<Hash32, i32> = HashMap::new();
            let mut recs: Vec<Record> = Vec::new();

            for m_ns in st.objects.values() {
                for versions in m_ns.values() {
                    v_before += versions.len() as u64;
                    let mut keep_idx = vec![false; versions.len()];
                    // 1. Protect every version visible at any named snapshot or active pin.
                    for &s in &protected {
                        if let Some(pos) = versions.iter().rposition(|o| o.seq <= s) {
                            keep_idx[pos] = true;
                        }
                    }
                    // 2. Apply keep_versions (latest N versions) and keep_since_ms.
                    let n_keep = opts.keep_versions.unwrap_or(versions.len());
                    let start = versions.len().saturating_sub(n_keep);
                    for i in start..versions.len() {
                        keep_idx[i] = true;
                    }
                    if let Some(since) = opts.keep_since_ms {
                        for (i, o) in versions.iter().enumerate() {
                            if o.ts_ms >= since {
                                keep_idx[i] = true;
                            }
                        }
                    }
                    // 3. Deleted keys: drop every version *before* the trailing tombstone that no
                    //    snapshot/pin needs, regardless of keep_versions/keep_since. The tombstone
                    //    itself is always kept: dropping it would resurrect retained earlier versions
                    //    (Phase 1.2 audit A1) and reset the key's version counter, so a later put
                    //    would reuse `v1` and published references would denote different bytes (A2).
                    //    A tombstone costs one small catalog record; the reclaimed bytes are the data.
                    if versions.last().is_some_and(|o| o.deleted) {
                        let last = versions.len() - 1;
                        keep_idx[last] = true;
                        if opts.prune_deleted {
                            for (i, k) in keep_idx.iter_mut().enumerate().take(last) {
                                let pinned = protected.iter().any(|&s| versions.iter().rposition(|o| o.seq <= s) == Some(i));
                                if !pinned {
                                    *k = false;
                                }
                            }
                        }
                    }
                    for (i, o) in versions.iter().enumerate() {
                        if !keep_idx[i] {
                            continue;
                        }
                        v_after += 1;
                        if o.deleted {
                            recs.push(Record::Delete {
                                ns: o.ns.clone(),
                                key: o.key.clone(),
                                version: o.version,
                                ts_ms: o.ts_ms,
                                orig_seq: Some(o.seq),
                            });
                        } else {
                            for c in o.chunks.iter() {
                                let lvl = self.policy(&o.ns).1;
                                live_chunks.entry(c.id).and_modify(|l| *l = (*l).max(lvl)).or_insert(lvl);
                            }
                            recs.push(Record::Put(PutRecord {
                                ns: o.ns.clone(),
                                key: o.key.clone(),
                                version: o.version,
                                ts_ms: o.ts_ms,
                                size: o.size,
                                root: o.root,
                                chunks: o.chunks.clone(),
                                meta: o.meta.clone(),
                                orig_seq: Some(o.seq),
                            }));
                        }
                    }
                }
            }
            let snaps: Vec<(String, u64)> = st.snapshots.iter().map(|(a, b)| (a.clone(), *b)).collect();
            (st.manifest.clone(), protected, recs, snaps, live_chunks, v_before, v_after, st.chunks.len() as u64)
        };
        let _ = protected_seqs;
        let mut all_recs = retained_records;
        for (name, s) in snapshots_list {
            all_recs.push(Record::Snapshot { name, seq: s, ts_ms: now_ms() });
        }

        // Inspect existing segments in parallel to decide which dense data-only segments can be kept verbatim.
        let footers: Vec<segment::Footer> = base_manifest
            .segments
            .par_iter()
            .map(|r| self.read_footer(&segment::segment_key(&r.id), &r.id))
            .collect::<Result<Vec<_>>>()?;

        let bytes_before: u64 = base_manifest.segments.iter().map(|s| s.bytes).sum();
        let mut kept_segs: Vec<SegRef> = Vec::new();
        let mut rewrite_idxs: Vec<usize> = Vec::new();
        let mut covered: HashSet<Hash32> = HashSet::new();

        for (idx, (sref, ft)) in base_manifest.segments.iter().zip(&footers).enumerate() {
            let mut total_b = 0u64;
            let mut live_b = 0u64;
            for e in &ft.entries {
                total_b += e.ulen as u64;
                if live_chunks.contains_key(&e.id) && !covered.contains(&e.id) {
                    live_b += e.ulen as u64;
                }
            }
            let dead_frac = if total_b == 0 { 1.0 } else { 1.0 - (live_b as f64 / total_b as f64) };
            // Keep untouched only if it carries no catalog records (so pruned records never resurface)
            // and its sparsity is below min_sparsity.
            if ft.records.is_empty() && dead_frac < opts.min_sparsity && live_b > 0 {
                kept_segs.push(sref.clone());
                for e in &ft.entries {
                    if live_chunks.contains_key(&e.id) {
                        covered.insert(e.id);
                    }
                }
            } else {
                rewrite_idxs.push(idx);
            }
        }

        let mut rep = CompactReport {
            manifest_seq: base_manifest.seq,
            segments_before: base_manifest.segments.len() as u64,
            segments_kept: kept_segs.len() as u64,
            segments_rewritten: rewrite_idxs.len() as u64,
            versions_before,
            versions_after,
            versions_pruned: versions_before.saturating_sub(versions_after),
            chunks_before,
            chunks_after: live_chunks.len() as u64,
            chunks_reclaimed: chunks_before.saturating_sub(live_chunks.len() as u64),
            bytes_before,
            bytes_after: bytes_before,
            dry_run: opts.dry_run,
            ..Default::default()
        };

        if opts.dry_run {
            rep.segments_after = kept_segs.len() as u64 + if rewrite_idxs.is_empty() { 0 } else { 1 };
            return Ok(rep);
        }

        let first_upload: Option<std::time::Instant>;
        let mut first_up: Option<std::time::Instant> = None;
        let mut new_segs: Vec<SegRef> = kept_segs;
        let new_seq = base_manifest.seq + 1;

        let mut cur_writer: Option<(SegmentWriter, PathBuf)> = None;
        fn open_writer<'a>(w: &'a mut Option<(SegmentWriter, PathBuf)>, staging: &Path, wid: &str) -> Result<&'a mut SegmentWriter> {
            if w.is_none() {
                let p = staging.join(format!("cmp-{wid}-{}.nseg.tmp", rand::random::<u64>()));
                *w = Some((SegmentWriter::create(&p)?, p));
            }
            Ok(&mut w.as_mut().unwrap().0)
        }
        let staging = self.backend.staging_dir();
        let wid = &self.writer_id;
        let seal_cur = |w: &mut Option<(SegmentWriter, PathBuf)>, records: &[u8], out_segs: &mut Vec<SegRef>, first_up: &mut Option<std::time::Instant>| -> Result<()> {
            if w.is_none() {
                let p = self.backend.staging_dir().join(format!("cmp-{}-{}.nseg.tmp", self.writer_id, rand::random::<u64>()));
                *w = Some((SegmentWriter::create(&p)?, p));
            }
            let (sw, _) = w.take().unwrap();
            let n = sw.len() as u64;
            let (path, id, len) = sw.finish(records)?;
            if let Err(e) = self.backend.put_file(&segment::segment_key(&id), &path) {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
            crate::iostat::wrote(crate::iostat::Cat::SegCompact, len, true);
            first_up.get_or_insert_with(std::time::Instant::now);
            out_segs.push(SegRef { id, bytes: len, chunks: n, seq: new_seq });
            Ok(())
        };

        // Copy live chunks from rewritten segments into new compacted segments.
        for idx in rewrite_idxs {
            let sref = &base_manifest.segments[idx];
            let skey = segment::segment_key(&sref.id);
            let ft = &footers[idx];
            let mut i = 0usize;
            while i < ft.entries.len() {
                let e = ft.entries[i];
                if e.codec == Codec::ZstdGroup {
                    let mut j = i + 1;
                    while j < ft.entries.len() && ft.entries[j].codec == Codec::ZstdGroup && ft.entries[j].off == e.off && ft.entries[j].clen == e.clen {
                        j += 1;
                    }
                    let group = &ft.entries[i..j];
                    let live_members: Vec<&segment::Entry> = group.iter().filter(|m| live_chunks.contains_key(&m.id) && !covered.contains(&m.id)).collect();
                    if !live_members.is_empty() {
                        let mut raw = vec![0u8; e.clen as usize];
                        self.backend.read_at(&skey, e.off, &mut raw)?;
                        if live_members.len() == group.len() {
                            // All members live: copy compressed group frame verbatim (zero re-compression).
                            let members: Vec<(Hash32, u32)> = group.iter().map(|m| (m.id, m.ulen)).collect();
                            let w = open_writer(&mut cur_writer, &staging, wid)?;
                            w.append_group(&members, &raw)?;
                            for m in group {
                                covered.insert(m.id);
                            }
                        } else {
                            // Partially live group: decode once, re-pack only live members.
                            let mut frame = vec![0u8; e.flen as usize];
                            codec::decompress_into(Codec::ZstdGroup, &raw, &mut frame)?;
                            if live_members.len() > 1 {
                                let mut cat = Vec::with_capacity(live_members.iter().map(|m| m.ulen as usize).sum());
                                let mut members = Vec::with_capacity(live_members.len());
                                for m in &live_members {
                                    cat.extend_from_slice(&frame[m.inner as usize..(m.inner + m.ulen) as usize]);
                                    members.push((m.id, m.ulen));
                                }
                                let mut out = Vec::new();
                                if codec::compress_group(&cat, live_members.iter().map(|m| live_chunks[&m.id]).max().unwrap_or(self.cfg.zstd_level), &mut out) {
                                    let w = open_writer(&mut cur_writer, &staging, wid)?;
                                    w.append_group(&members, &out)?;
                                } else {
                                    let w = open_writer(&mut cur_writer, &staging, wid)?;
                                    for m in &live_members {
                                        let sl = &frame[m.inner as usize..(m.inner + m.ulen) as usize];
                                        let mut o = Vec::new();
                                        let c = codec::compress(sl, live_chunks[&m.id], self.cfg.entropy_probe, &mut o);
                                        let payload = if c == Codec::Raw { sl } else { &o };
                                        w.append(m.id, c, payload, m.ulen)?;
                                    }
                                }
                            } else {
                                let m = live_members[0];
                                let sl = &frame[m.inner as usize..(m.inner + m.ulen) as usize];
                                let mut o = Vec::new();
                                let c = codec::compress(sl, live_chunks[&m.id], self.cfg.entropy_probe, &mut o);
                                let payload = if c == Codec::Raw { sl } else { &o };
                                let w = open_writer(&mut cur_writer, &staging, wid)?;
                                w.append(m.id, c, payload, m.ulen)?;
                            }
                            for m in live_members {
                                covered.insert(m.id);
                            }
                        }
                        if cur_writer.as_ref().is_some_and(|(w, _)| w.frame_bytes() >= self.cfg.segment_target) {
                            seal_cur(&mut cur_writer, &[], &mut new_segs, &mut first_up)?;
                        }
                    }
                    i = j;
                } else {
                    if live_chunks.contains_key(&e.id) && !covered.contains(&e.id) {
                        let mut raw = vec![0u8; e.clen as usize];
                        self.backend.read_at(&skey, e.off, &mut raw)?;
                        let w = open_writer(&mut cur_writer, &staging, wid)?;
                        w.append(e.id, e.codec, &raw, e.ulen)?;
                        covered.insert(e.id);
                        if w.frame_bytes() >= self.cfg.segment_target {
                            seal_cur(&mut cur_writer, &[], &mut new_segs, &mut first_up)?;
                        }
                    }
                    i += 1;
                }
            }
        }

        // Seal final segment carrying all retained catalog records (with orig_seq preserved).
        let encoded_recs = record::encode(&all_recs);
        seal_cur(&mut cur_writer, &encoded_recs, &mut new_segs, &mut first_up)?;
        first_upload = first_up;

        if first_upload.map(|t| t.elapsed() > self.lease).unwrap_or(false) {
            return Err(Error::Conflict("writer lease expired during compaction; retry".into()));
        }

        let mut m = Manifest {
            format: manifest::FORMAT,
            seq: new_seq,
            ts_ms: now_ms(),
            writer: self.writer_id.clone(),
            segments: new_segs,
            op: String::new(),
        };
        self.publish(&mut m, first_upload)?;

        rep.manifest_seq = new_seq;
        rep.segments_after = m.segments.len() as u64;
        rep.bytes_after = m.segments.iter().map(|s| s.bytes).sum();
        self.refresh()?;
        Ok(rep)
    }

    /// Maintenance debt (Phase 1.6): `(groups, input bytes)` an unbounded plan would merge on
    /// the in-memory manifest now. Pure: no I/O, no reconciliation.
    pub fn merge_debt(&self, o: &crate::maintenance::MergeOptions) -> (u64, u64) {
        let sizes: Vec<u64> = self.state.read().unwrap().manifest.segments.iter().map(|r| r.bytes).collect();
        let mut u = o.clone();
        u.max_input_bytes = u64::MAX;
        let g = crate::maintenance::plan(&sizes, &u, self.cfg.segment_target);
        (g.len() as u64, g.iter().map(|r| sizes[r.clone()].iter().sum::<u64>()).sum())
    }

    /// Merge adjacent runs of small segments in place (Phase 1.5, R-9). See [`crate::maintenance`].
    ///
    /// Frames are copied verbatim (no recompression). Each output segment holds its members'
    /// frames and catalog records in manifest order, with every record's sequence number made
    /// explicit, so the catalog rebuilt from the new manifest equals the old one. Retention is
    /// unchanged: no version is dropped. The merged-away segments are left for `gc`, which keeps
    /// them for the grace period because the superseded manifest references them.
    pub fn merge_segments(&self, o: &crate::maintenance::MergeOptions) -> Result<MergeReport> {
        self.reconcile()?;
        self.refresh()?;
        let plan = self.plan_merge(o)?;
        if plan.groups.is_empty() || o.dry_run {
            return Ok(plan.report());
        }
        let prepared = self.prepare_merge(plan)?;
        self.publish_merge(prepared)
    }

    /// Split-phase merge, step 1 (Phase 1.6, Workstream B): an immutable plan against the
    /// in-memory manifest. Pure: no I/O. Refuses options whose work bound cannot be honoured
    /// (see [`crate::maintenance::MergeOptions::validate`]).
    pub fn plan_merge(&self, o: &crate::maintenance::MergeOptions) -> Result<MergePlan> {
        use crate::iostat::{timed, Phase};
        o.validate(self.cfg.segment_target).map_err(Error::Invalid)?;
        let t_plan = std::time::Instant::now();
        let base = { self.state.read().unwrap().manifest.clone() };
        let sizes: Vec<u64> = base.segments.iter().map(|r| r.bytes).collect();
        let ranges = crate::maintenance::plan(&sizes, o, self.cfg.segment_target);
        timed(Phase::MergePlan, t_plan.elapsed().as_micros() as u64);
        Ok(MergePlan {
            base_seq: base.seq,
            segments_before: base.segments.len() as u64,
            groups: ranges.iter().map(|g| base.segments[g.clone()].to_vec()).collect(),
        })
    }

    /// Split-phase merge, step 2: build and upload one output segment per group. Reads only
    /// immutable segment files and changes no store state, so it runs concurrently with commits.
    /// The outputs are unreferenced until [`Store::publish_merge`]; the writer lease, checked at
    /// publication, keeps them younger than the GC grace period until then.
    pub fn prepare_merge(&self, plan: MergePlan) -> Result<PreparedMerge> {
        use crate::iostat::{timed, Phase};
        let mut first_upload: Option<std::time::Instant> = None;
        let mut outputs = Vec::with_capacity(plan.groups.len());
        let mut area: Vec<u8> = Vec::new();
        for members in &plan.groups {
            let t_prep = std::time::Instant::now();
            let tmp = self.backend.staging_dir().join(format!("mrg-{}-{}.nseg.tmp", self.writer_id, rand::random::<u64>()));
            let mut w = SegmentWriter::create(&tmp)?;
            let res = (|| -> Result<(String, u64, u64, Vec<segment::Entry>)> {
                let mut recs: Vec<Record> = Vec::new();
                for r in members {
                    let key = segment::segment_key(&r.id);
                    let ft = self.read_footer(&key, &r.id)?;
                    // one read of the frame area, then frames are copied in entry order
                    let end = ft.entries.iter().map(|e| e.off + e.clen as u64).max().unwrap_or(8);
                    area.resize((end - 8) as usize, 0);
                    self.backend.read_at(&key, 8, &mut area)?;
                    let frame = |e: &segment::Entry| &area[(e.off - 8) as usize..(e.off - 8 + e.clen as u64) as usize];
                    let mut i = 0;
                    while i < ft.entries.len() {
                        let e = ft.entries[i];
                        if e.codec == Codec::ZstdGroup {
                            let mut j = i + 1;
                            while j < ft.entries.len() && ft.entries[j].codec == Codec::ZstdGroup && ft.entries[j].off == e.off && ft.entries[j].clen == e.clen {
                                j += 1;
                            }
                            let m: Vec<(Hash32, u32)> = ft.entries[i..j].iter().map(|x| (x.id, x.ulen)).collect();
                            w.append_group(&m, frame(&e))?;
                            i = j;
                        } else {
                            w.append(e.id, e.codec, frame(&e), e.ulen)?;
                            i += 1;
                        }
                    }
                    for rec in record::decode(&ft.records)? {
                        recs.push(match rec {
                            Record::Put(mut p) => {
                                p.orig_seq.get_or_insert(r.seq);
                                Record::Put(p)
                            }
                            Record::Delete { ns, key, version, ts_ms, orig_seq } => Record::Delete { ns, key, version, ts_ms, orig_seq: Some(orig_seq.unwrap_or(r.seq)) },
                            snap @ Record::Snapshot { .. } => snap,
                        });
                    }
                }
                let n = w.len() as u64;
                let (path, id, len, entries) = w.finish_with_entries(&record::encode(&recs))?;
                timed(Phase::MergePrepare, t_prep.elapsed().as_micros() as u64);
                crate::fault::hit("store.merge.before_upload")?;
                let t_up = std::time::Instant::now();
                self.backend.put_file(&segment::segment_key(&id), &path)?;
                timed(Phase::MergeUpload, t_up.elapsed().as_micros() as u64);
                crate::iostat::wrote(crate::iostat::Cat::SegMerge, len, true);
                Ok((id, len, n, entries))
            })();
            let (id, len, n, entries) = match res {
                Ok(x) => x,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            };
            first_upload.get_or_insert_with(std::time::Instant::now);
            // Entries were just written by `SegmentWriter` with identical `(off, clen, ulen, codec,
            // inner, flen)` to `parse_footer`; install_merge uses only `id` and `entries`, avoiding
            // a redundant disk read + footer hash + zstd decode of the merged records.
            let footer = segment::Footer { id: id.clone(), entries, records: Vec::new(), file_len: len };
            let seq = members.iter().map(|r| r.seq).max().unwrap_or(plan.base_seq);
            outputs.push((SegRef { id, bytes: len, chunks: n, seq }, footer));
        }
        Ok(PreparedMerge { plan, outputs, first_upload })
    }

    /// Split-phase merge, step 3: validate the prepared groups against the **current** manifest,
    /// rebase them onto it, publish, and install the result in memory without a catalog rebuild.
    ///
    /// A group is still valid iff its members appear in the current manifest as one contiguous
    /// run, in the same order. Commits only append segments, so groups of a plan made before
    /// them stay valid; a group whose inputs were replaced (another merge, a compaction) is
    /// dropped, and its output is left for GC. Replacing each valid run in place keeps every
    /// segment's position relative to all others, which is what the catalog depends on
    /// (docs/ARCHITECTURE.md, "Split-phase merge").
    ///
    /// Callers must serialize this with commits (the store's single writer does).
    pub fn publish_merge(&self, p: PreparedMerge) -> Result<MergeReport> {
        use crate::iostat::Phase;
        self.reconcile()?;
        let PreparedMerge { plan, outputs, first_upload } = p;
        if first_upload.map(|t| t.elapsed() > self.lease).unwrap_or(false) {
            return Err(Error::Conflict("writer lease expired during merge; retry".into()));
        }
        let cur = { self.state.read().unwrap().manifest.clone() };
        let pos: std::collections::HashMap<&str, usize> = cur.segments.iter().enumerate().map(|(i, r)| (r.id.as_str(), i)).collect();
        // (start in the current manifest, member count, output, footer), sorted by start
        let mut valid: Vec<(usize, usize, SegRef, segment::Footer)> = Vec::new();
        let mut rep = MergeReport { manifest_seq: cur.seq, segments_before: cur.segments.len() as u64, ..Default::default() };
        for (members, (out, footer)) in plan.groups.iter().zip(outputs) {
            let ok = pos.get(members[0].id.as_str()).is_some_and(|&s| {
                s + members.len() <= cur.segments.len() && members.iter().zip(&cur.segments[s..]).all(|(a, b)| a.id == b.id && a.seq == b.seq && a.bytes == b.bytes)
            });
            if ok {
                rep.input_bytes += members.iter().map(|r| r.bytes).sum::<u64>();
                rep.output_bytes += out.bytes;
                valid.push((pos[members[0].id.as_str()], members.len(), out, footer));
            } else {
                rep.stale_groups += 1;
            }
        }
        valid.sort_by_key(|v| v.0);
        if valid.is_empty() {
            rep.segments_after = rep.segments_before;
            return Ok(rep);
        }
        let mut segs = Vec::with_capacity(cur.segments.len());
        let mut next = 0;
        for (start, len, out, _) in &valid {
            segs.extend_from_slice(&cur.segments[next..*start]);
            segs.push(out.clone());
            next = start + len;
        }
        segs.extend_from_slice(&cur.segments[next..]);
        let new_seq = cur.seq + 1;
        let mut m = Manifest { format: manifest::FORMAT, seq: new_seq, ts_ms: now_ms(), writer: self.writer_id.clone(), segments: segs, op: String::new() };
        crate::fault::hit("store.merge.before_manifest")?;
        crate::iostat::time(Phase::MergePublish, || self.publish(&mut m, first_upload))?;
        rep.groups = valid.len() as u64;
        rep.segments_after = m.segments.len() as u64;
        rep.manifest_seq = new_seq;
        crate::iostat::time(Phase::MergeInstall, || self.install_merge(cur.seq, m, &valid))?;
        Ok(rep)
    }

    /// Install a published merge manifest `m` (built from the manifest `base_seq` by replacing
    /// the runs in `valid`) in memory. Equivalent to a full catalog rebuild from `m`:
    /// - objects and snapshots: unchanged, because an output holds its members' records in order
    ///   with explicit sequence numbers;
    /// - chunk locations: a chunk resolves to its first occurrence in manifest order. Only chunks
    ///   whose first occurrence was in a member move, to their first occurrence in the output
    ///   (outputs copy members' entries in order); every other location is untouched because
    ///   slots are never renumbered.
    fn install_merge(&self, base_seq: u64, m: Manifest, valid: &[(usize, usize, SegRef, segment::Footer)]) -> Result<()> {
        let compact = {
            let mut st = self.state.write().unwrap();
            if st.manifest.seq != base_seq || st.slots.len() != st.manifest.segments.len() {
                drop(st);
                return self.refresh().map(|_| ());
            }
            let mut slots = Vec::with_capacity(m.segments.len());
            let mut next = 0;
            for (start, len, _, footer) in valid {
                slots.extend_from_slice(&st.slots[next..*start]);
                let members: std::collections::HashSet<u32> = st.slots[*start..start + len].iter().copied().collect();
                let slot = st.segs.len() as u32;
                st.segs.push(Arc::from(segment::segment_key(&footer.id)));
                slots.push(slot);
                let mut seen: std::collections::HashSet<Hash32> = std::collections::HashSet::with_capacity(footer.entries.len());
                for e in &footer.entries {
                    if !seen.insert(e.id) {
                        continue;
                    }
                    if let Some(l) = st.chunks.get_mut(&e.id) {
                        if members.contains(&l.seg) {
                            *l = Loc { seg: slot, off: e.off, clen: e.clen, ulen: e.ulen, codec: e.codec, inner: e.inner, flen: e.flen };
                        }
                    }
                }
                next = start + len;
            }
            slots.extend_from_slice(&st.slots[next..]);
            st.slots = slots;
            st.manifest = m;
            st.needs_compaction()
        };
        if compact {
            self.refresh()?;
        }
        Ok(())
    }

    /// Reclaim storage that no retained state can reference.
    ///
    /// Reachability: every segment listed by the newest manifest OR by any manifest referenced by
    /// an active unexpired reader pin (`pin/`) is considered live. Unreferenced segments are
    /// deleted only if (a) their age is known and exceeds `grace`, and (b) a fresh manifest +
    /// active-pin check immediately before deletion confirms they are still unreferenced.
    pub fn gc(&self, o: &GcOptions) -> Result<GcReport> {
        let mut rep = GcReport::default();
        let grace_ms = o.grace.as_millis() as u64;
        // Liveness (Phase 1.2, audit A4). A segment is live if it is referenced by
        //  (a) the newest manifest,
        //  (b) a manifest named by an active pin, or
        //  (c) any manifest that was *current* within the last `grace` — i.e. whose successor was
        //      published less than `grace` ago. Readers that loaded it moments before a compaction
        //      superseded it are still reading its segments; they get `grace` to finish or refresh.
        // Phase 1.1 only used (a)+(b) and aged orphans by segment mtime, so a compaction followed by
        // GC deleted every superseded (old) segment immediately under such readers.
        // Returns (newest manifest, live segment keys, manifest seqs that must not be deleted).
        let collect_live = || -> Result<(Manifest, std::collections::HashSet<String>, std::collections::HashSet<u64>)> {
            let (m, _) = manifest::load_latest(&*self.backend)?;
            let now = now_ms();
            let mut live: std::collections::HashSet<String> = m.segments.iter().map(|r| segment::segment_key(&r.id)).collect();
            let mut keep = std::collections::HashSet::new();
            keep.insert(m.seq);
            let add = |seq: u64, live: &mut std::collections::HashSet<String>| {
                match self.backend.get(&manifest::manifest_key(seq)).and_then(|b| manifest::decode(&b)) {
                    Ok(pm) => {
                        live.extend(pm.segments.iter().map(|r| segment::segment_key(&r.id)));
                        true
                    }
                    Err(_) => false,
                }
            };
            for p in self.active_pins()? {
                keep.insert(p.seq);
                add(p.seq, &mut live);
            }
            // Walk older manifests newest-first; stop at the first one superseded >= grace ago.
            let mut seqs: Vec<u64> = self.backend.list("manifest/")?.iter().filter_map(|k| manifest::parse_seq(k)).filter(|&s| s < m.seq).collect();
            seqs.sort_unstable_by(|a, b| b.cmp(a));
            let mut successor_ts = m.ts_ms;
            for s in seqs {
                if now.saturating_sub(successor_ts) >= grace_ms {
                    break;
                }
                if let Ok(pm) = self.backend.get(&manifest::manifest_key(s)).and_then(|b| manifest::decode(&b)) {
                    // Only a manifest that references segments no newer manifest references (the
                    // predecessor of a compaction) has to survive; append-only predecessors are
                    // subsets of their successors, so manifest retention is unchanged for them.
                    let mut contributes = false;
                    for r in &pm.segments {
                        contributes |= live.insert(segment::segment_key(&r.id));
                    }
                    if contributes {
                        keep.insert(s);
                    }
                    successor_ts = pm.ts_ms;
                }
            }
            Ok((m, live, keep))
        };
        let (m, live, keep) = collect_live()?;
        let now = now_ms();
        let seg_age = |k: &str| -> std::result::Result<u64, Option<Error>> {
            match self.backend.modified_ms(k) {
                Ok(Some(t)) => Ok(now_ms().saturating_sub(t)),
                Ok(None) => Err(None),
                Err(e) => Err(Some(e)),
            }
        };
        let mut candidates = Vec::new();
        for k in self.backend.list("seg/")? {
            if live.contains(&k) {
                continue;
            }
            // Segment age still matters for orphans of in-flight transactions (never referenced
            // yet): they are protected by `grace > lease` exactly as before.
            match seg_age(&k) {
                Ok(age) if age >= grace_ms => candidates.push(k),
                Ok(_) => rep.young_orphans_kept += 1,
                Err(None) => rep.unknown_age_kept += 1,
                Err(Some(Error::NotFound(_))) => {}
                Err(Some(e)) => rep.errors.push(format!("{k}: {e}")),
            }
        }
        // Re-validate once against the newest manifest, pins and grace window right before
        // deleting (one pass instead of one per segment), then re-check each segment's age
        // immediately before its delete: a content-addressed segment re-uploaded by a retrying
        // writer gets a fresh mtime and must survive.
        let (live2, pinned_seqs) = if candidates.is_empty() { (live, keep) } else {
            let (_, l2, k2) = collect_live()?;
            (l2, keep.into_iter().chain(k2).collect())
        };
        let budget = if o.max_deletes == 0 { usize::MAX } else { o.max_deletes };
        let mut deletes = 0usize;
        for k in candidates {
            if deletes >= budget {
                rep.deferred += 1;
                continue;
            }
            if live2.contains(&k) {
                continue;
            }
            match seg_age(&k) {
                Ok(age) if age >= grace_ms => {}
                Ok(_) => {
                    rep.young_orphans_kept += 1;
                    continue;
                }
                _ => continue,
            }
            let bytes = self.backend.size(&k).unwrap_or(0);
            if !o.dry_run {
                if let Err(e) = crate::fault::hit("store.gc.delete_segment").map_err(Error::from).and_then(|_| self.backend.delete(&k)) {
                    rep.errors.push(format!("{k}: {e}"));
                    continue;
                }
            }
            rep.orphan_segments_deleted += 1;
            rep.orphan_bytes += bytes;
            deletes += 1;
        }
        // Clean up expired pin files.
        for k in self.backend.list("pin/")? {
            if let Ok(b) = self.backend.get(&k) {
                if let Ok(p) = serde_json::from_slice::<PinInfo>(&b) {
                    if p.expires_ms != 0 && p.expires_ms <= now {
                        if !o.dry_run {
                            let _ = self.backend.delete(&k);
                        }
                        rep.expired_pins_deleted += 1;
                    }
                }
            }
        }
        // Old manifests and checkpoints are derived/superseded: keep the newest few and any pinned manifests.
        let mut seqs: Vec<u64> = self.backend.list("manifest/")?.iter().filter_map(|k| manifest::parse_seq(k)).collect();
        seqs.sort();
        let cutoff = m.seq.saturating_sub(o.keep_manifests.max(2) as u64 - 1);
        let mut doomed: Vec<u64> = seqs.into_iter().filter(|&s| s < cutoff && !pinned_seqs.contains(&s)).collect();
        let room = budget.saturating_sub(deletes);
        if doomed.len() > room {
            rep.deferred += (doomed.len() - room) as u64;
            doomed.truncate(room); // ascending: the oldest are deleted first
        }
        if let (Some(&hi), false) = (doomed.last(), o.dry_run) {
            // Fence first: stale writers that later re-create a deleted sequence number are rejected.
            crate::iostat::wrote(crate::iostat::Cat::PinBoundary, 8, true);
            self.backend.create_if_absent(&format!("gc/boundary-{hi:020}"), b"boundary")?;
        }
        for sq in doomed {
            if !o.dry_run {
                crate::fault::hit("store.gc.delete_manifest")?;
                self.backend.delete(&manifest::manifest_key(sq))?;
            }
            rep.manifests_deleted += 1;
        }
        if !o.dry_run {
            let mut bs: Vec<String> = self.backend.list("gc/")?;
            bs.sort();
            let n = bs.len().saturating_sub(1);
            for k in bs.into_iter().take(n) {
                self.backend.delete(&k)?;
            }
        }
        let mut cks: Vec<u64> = self.backend.list("ckpt/")?.iter().filter_map(|k| k.strip_prefix("ckpt/")?.strip_suffix(".nck")?.parse().ok()).collect();
        cks.sort();
        let n = cks.len().saturating_sub(o.keep_checkpoints.max(1));
        for sq in cks.into_iter().take(n) {
            if !o.dry_run {
                self.backend.delete(&ckpt_key(sq))?;
            }
            rep.checkpoints_deleted += 1;
        }
        Ok(rep)
    }

    // ---------------------------------------------------------------- reads

    pub fn namespaces(&self) -> Vec<String> {
        self.state.read().unwrap().objects.keys().cloned().collect()
    }

    pub fn head(&self, ns: &str, key: &str, sel: Selector) -> Result<Arc<ObjectInfo>> {
        let st = self.state.read().unwrap();
        let sel = self.resolve_sel(&st, sel);
        let versions = st.objects.get(ns).and_then(|m| m.get(key)).ok_or_else(|| Error::NotFound(format!("{ns}/{key}")))?;
        let o = select(versions, sel).ok_or_else(|| Error::NotFound(format!("{ns}/{key} ({sel:?})")))?;
        if o.deleted && !matches!(sel, Selector::Version(_)) {
            return Err(Error::NotFound(format!("{ns}/{key} (deleted at v{})", o.version)));
        }
        Ok(o.clone())
    }

    fn resolve_sel(&self, _st: &State, sel: Selector) -> Selector {
        sel
    }

    pub fn snapshot_seq(&self, name: &str) -> Option<u64> {
        self.state.read().unwrap().snapshots.get(name).copied()
    }
    pub fn snapshots(&self) -> Vec<(String, u64)> {
        self.state.read().unwrap().snapshots.iter().map(|(a, b)| (a.clone(), *b)).collect()
    }

    pub fn versions(&self, ns: &str, key: &str) -> Vec<Arc<ObjectInfo>> {
        self.state.read().unwrap().objects.get(ns).and_then(|m| m.get(key)).cloned().unwrap_or_default()
    }

    /// List live objects under a key prefix, as visible under `sel` (metadata / temporal listing).
    pub fn list(&self, ns: &str, prefix: &str, sel: Selector) -> Vec<Arc<ObjectInfo>> {
        let st = self.state.read().unwrap();
        let Some(m) = st.objects.get(ns) else { return vec![] };
        m.range(prefix.to_string()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .filter_map(|(_, v)| select(v, sel))
            .filter(|o| !o.deleted)
            .cloned()
            .collect()
    }

    /// All visible (non-deleted) latest object versions across a namespace, for indexing.
    pub fn all_versions_since(&self, ns: &str, after_seq: u64) -> Vec<Arc<ObjectInfo>> {
        let st = self.state.read().unwrap();
        let Some(m) = st.objects.get(ns) else { return vec![] };
        m.values().flat_map(|v| v.iter()).filter(|o| o.seq > after_seq).cloned().collect()
    }

    fn locate(&self, ids: &[ChunkRef]) -> Result<Vec<(Arc<str>, Loc)>> {
        let st = self.state.read().unwrap();
        ids.iter()
            .map(|c| {
                let l = st.chunks.get(&c.id).ok_or_else(|| Error::corrupt(format!("missing chunk {:?}", c.id)))?;
                Ok((st.segs[l.seg as usize].clone(), *l))
            })
            .collect()
    }

    fn decode_frame(&self, id: &Hash32, loc: &Loc, src: &[u8], dst: &mut [u8]) -> Result<()> {
        codec::decompress_into(loc.codec, src, dst)?;
        if self.verify_reads && self.keys.chunk_id(dst) != *id {
            return Err(Error::corrupt(format!("chunk {:?} content hash mismatch", id)));
        }
        Ok(())
    }

    /// Read `len` bytes at `off` of an object version, touching only the chunks that overlap.
    pub fn read_range(&self, o: &ObjectInfo, off: u64, len: u64) -> Result<Vec<u8>> {
        let end = off.saturating_add(len).min(o.size);
        if off >= end {
            return Ok(Vec::new());
        }
        let first = o.starts.partition_point(|&s| s <= off) - 1;
        let last = o.starts.partition_point(|&s| s < end) - 1;
        let refs = &o.chunks[first..=last];
        let mut buf = vec![0u8; (o.starts[last] + refs.last().unwrap().len as u64 - o.starts[first]) as usize];
        self.read_chunks_into(refs, &mut buf)?;
        let base = o.starts[first];
        let lo = (off - base) as usize;
        let hi = (end - base) as usize;
        if lo == 0 && hi == buf.len() {
            return Ok(buf);
        }
        Ok(buf[lo..hi].to_vec())
    }

    /// Random-access read of a small byte range whose exact content hash is already known
    /// (`expect` = first 16 bytes of unkeyed BLAKE3 of exactly those bytes, as the index records
    /// for every fragment it derived from chunk-verified store bytes).
    ///
    /// Each overlapping frame is decoded only up to the last byte needed (`decompress_prefix`), on
    /// the calling thread, with no whole-chunk hashing. Integrity: the delivered bytes are verified
    /// against `expect`. On a mismatch (corrupt frame, or an index entry that disagrees with the
    /// store) this falls back to [`read_range`], which verifies every whole chunk against its
    /// content ID, so the bytes returned are always verified one way or the other. With
    /// `verify_reads` off, no hash is computed (same contract as `read_range`).
    pub fn read_fragment(&self, o: &ObjectInfo, off: u64, len: u64, expect: &[u8; 16]) -> Result<Vec<u8>> {
        const SCRATCH_RETAIN_CAP: usize = 256 << 10;
        thread_local! {
            static FRAG_SCRATCH: std::cell::RefCell<(Vec<u8>, Vec<u8>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
        }
        let end = off.saturating_add(len).min(o.size);
        if off >= end {
            return Ok(Vec::new());
        }
        let first = o.starts.partition_point(|&s| s <= off) - 1;
        let last = o.starts.partition_point(|&s| s < end) - 1;
        let locs = self.locate(&o.chunks[first..=last])?;
        let mut out = Vec::with_capacity((end - off) as usize);
        let attempt = FRAG_SCRATCH.with(|cell| -> Result<()> {
            let mut bufs = cell.borrow_mut();
            struct CapGuard<'a>(&'a mut (Vec<u8>, Vec<u8>));
            impl Drop for CapGuard<'_> {
                fn drop(&mut self) {
                    if self.0.0.capacity() > SCRATCH_RETAIN_CAP {
                        self.0.0 = Vec::new();
                    }
                    if self.0.1.capacity() > SCRATCH_RETAIN_CAP {
                        self.0.1 = Vec::new();
                    }
                }
            }
            let guard = CapGuard(&mut bufs);
            let (src, scratch) = (&mut guard.0.0, &mut guard.0.1);
            let mut i = 0usize;
            while i < locs.len() {
                let (seg, l) = &locs[i];
                let cstart = o.starts[first + i];
                let lo = off.max(cstart) - cstart;
                let hi = end.min(cstart + l.ulen as u64) - cstart;
                if l.codec == Codec::Raw {
                    if l.inner != 0 || lo > hi || hi > l.clen as u64 {
                        return Err(Error::corrupt("raw frame extent"));
                    }
                    let read_off = l.off.checked_add(lo).ok_or_else(|| Error::corrupt("raw frame offset overflow"))?;
                    let want = (hi - lo) as usize;
                    let old = out.len();
                    out.resize(old + want, 0);
                    self.backend.read_at(seg, read_off, &mut out[old..])?;
                    i += 1;
                } else if l.codec == Codec::ZstdGroup {
                    // Coalesce consecutive chunks belonging to the same grouped frame so a
                    // fragment straddling a chunk boundary inside one group decodes it once.
                    let mut j = i + 1;
                    let mut max_hi = (l.inner as u64).checked_add(hi).ok_or_else(|| Error::corrupt("group offset overflow"))?;
                    while j < locs.len()
                        && locs[j].1.codec == Codec::ZstdGroup
                        && locs[j].0 == *seg
                        && locs[j].1.off == l.off
                        && locs[j].1.clen == l.clen
                    {
                        let cs = o.starts[first + j];
                        let hj = end.min(cs + locs[j].1.ulen as u64) - cs;
                        let fhi = (locs[j].1.inner as u64).checked_add(hj).ok_or_else(|| Error::corrupt("group offset overflow"))?;
                        max_hi = max_hi.max(fhi);
                        j += 1;
                    }
                    src.resize(l.clen as usize, 0);
                    self.backend.read_at(seg, l.off, src)?;
                    scratch.resize(max_hi as usize, 0);
                    codec::decompress_prefix(Codec::ZstdGroup, src, scratch)?;
                    for k in i..j {
                        let lk = &locs[k].1;
                        let cs = o.starts[first + k];
                        let lk_lo = off.max(cs) - cs;
                        let lk_hi = end.min(cs + lk.ulen as u64) - cs;
                        let flo = lk.inner as usize + lk_lo as usize;
                        let fhi = lk.inner as usize + lk_hi as usize;
                        let s = scratch.get(flo..fhi).ok_or_else(|| Error::corrupt("group frame extent"))?;
                        out.extend_from_slice(s);
                    }
                    i = j;
                } else {
                    src.resize(l.clen as usize, 0);
                    self.backend.read_at(seg, l.off, src)?;
                    scratch.resize(hi as usize, 0);
                    codec::decompress_prefix(l.codec, src, scratch)?;
                    let s = scratch.get(lo as usize..hi as usize).ok_or_else(|| Error::corrupt("frame extent"))?;
                    out.extend_from_slice(s);
                    i += 1;
                }
            }
            Ok(())
        });
        if !self.verify_reads && attempt.is_ok() {
            return Ok(out);
        }
        if attempt.is_ok() && blake3::hash(&out).as_bytes()[..16] == expect[..] {
            return Ok(out);
        }
        self.read_range(o, off, len)
    }

    /// Decode a contiguous run of chunks into `out` (sum of lengths). Adjacent frames within the
    /// same segment are coalesced into one positioned read; frames decode in parallel.
    pub fn read_chunks_into(&self, refs: &[ChunkRef], out: &mut [u8]) -> Result<()> {
        let locs = self.locate(refs)?;
        // Coalesce into runs of physically adjacent frames.
        let is_grp = |l: &Loc| l.codec == Codec::ZstdGroup;
        let mut runs: Vec<(usize, usize)> = Vec::new(); // [i, j)
        let mut i = 0;
        while i < locs.len() {
            let mut j = i + 1;
            if is_grp(&locs[i].1) {
                // consecutive members of one group frame: one read + one decode
                while j < locs.len() && locs[j].0 == locs[i].0 && is_grp(&locs[j].1) && locs[j].1.off == locs[i].1.off {
                    j += 1;
                }
            } else {
                let mut span = locs[i].1.clen as u64;
                while j < locs.len() && locs[j].0 == locs[i].0 && !is_grp(&locs[j].1) && locs[j].1.off == locs[j - 1].1.off + locs[j - 1].1.clen as u64 && span < (8 << 20) {
                    span += locs[j].1.clen as u64;
                    j += 1;
                }
            }
            runs.push((i, j));
            i = j;
        }
        // Split `out` into per-chunk destination slices.
        let mut dsts: Vec<&mut [u8]> = Vec::with_capacity(refs.len());
        let mut rest = out;
        for r in refs {
            let (a, b) = std::mem::take(&mut rest).split_at_mut(r.len as usize);
            dsts.push(a);
            rest = b;
        }
        let mut per_run: Vec<Vec<&mut [u8]>> = Vec::with_capacity(runs.len());
        let mut it = dsts.into_iter();
        for &(a, b) in &runs {
            per_run.push(it.by_ref().take(b - a).collect());
        }
        let work = |((a, b), dsts): ((usize, usize), Vec<&mut [u8]>)| -> Result<()> {
            let (seg, l0) = &locs[a];
            if is_grp(l0) {
                let mut src = vec![0u8; l0.clen as usize];
                self.backend.read_at(seg, l0.off, &mut src)?;
                let mut frame = vec![0u8; l0.flen as usize];
                codec::decompress_into(Codec::ZstdGroup, &src, &mut frame)?;
                for (k, dst) in (a..b).zip(dsts) {
                    let l = &locs[k].1;
                    if l.ulen as usize != dst.len() || l.inner as usize + l.ulen as usize > frame.len() {
                        return Err(Error::corrupt("group member extent mismatch"));
                    }
                    dst.copy_from_slice(&frame[l.inner as usize..(l.inner + l.ulen) as usize]);
                    if self.verify_reads && self.keys.chunk_id(dst) != refs[k].id {
                        return Err(Error::corrupt(format!("chunk {:?} content hash mismatch", refs[k].id)));
                    }
                }
                return Ok(());
            }
            let span: u64 = locs[a..b].iter().map(|x| x.1.clen as u64).sum();
            let mut src = vec![0u8; span as usize];
            self.backend.read_at(seg, l0.off, &mut src)?;
            let mut p = 0usize;
            for (k, dst) in (a..b).zip(dsts) {
                let l = &locs[k].1;
                if l.ulen as usize != dst.len() {
                    return Err(Error::corrupt("chunk length mismatch between record and segment"));
                }
                self.decode_frame(&refs[k].id, l, &src[p..p + l.clen as usize], dst)?;
                p += l.clen as usize;
            }
            Ok(())
        };
        // A single run (the common case for small range reads) runs on the calling thread: handing
        // it to the rayon pool costs a cross-thread wake-up and wait for no parallelism (Phase 1.2).
        if runs.len() == 1 {
            return work((runs[0], per_run.pop().unwrap()));
        }
        runs.into_par_iter().zip(per_run.into_par_iter()).try_for_each(work)
    }

    /// Stream a full object to `w` with bounded memory (≈ `batch_bytes` of decoded data in flight).
    pub fn read_to(&self, o: &ObjectInfo, w: &mut dyn Write) -> Result<u64> {
        const BATCH: u64 = 32 << 20;
        let mut buf = Vec::new();
        let mut i = 0;
        let mut total = 0;
        while i < o.chunks.len() {
            let mut j = i;
            let mut bytes = 0u64;
            while j < o.chunks.len() && (bytes < BATCH || j == i) {
                bytes += o.chunks[j].len as u64;
                j += 1;
            }
            buf.resize(bytes as usize, 0);
            self.read_chunks_into(&o.chunks[i..j], &mut buf)?;
            w.write_all(&buf)?;
            total += bytes;
            i = j;
        }
        Ok(total)
    }

    /// Compressed bytes on storage for this object version's chunks (what a full download costs).
    pub fn stored_size(&self, o: &ObjectInfo) -> u64 {
        let st = self.state.read().unwrap();
        o.chunks.iter().filter_map(|c| st.chunks.get(&c.id)).map(|l| l.clen as u64).sum()
    }

    pub fn get_bytes(&self, ns: &str, key: &str, sel: Selector) -> Result<Vec<u8>> {
        let o = self.head(ns, key, sel)?;
        let mut v = Vec::with_capacity(o.size as usize);
        const BATCH: u64 = 32 << 20;
        let mut i = 0;
        while i < o.chunks.len() {
            let mut j = i;
            let mut bytes = 0u64;
            while j < o.chunks.len() && (bytes < BATCH || j == i) {
                bytes += o.chunks[j].len as u64;
                j += 1;
            }
            let start = v.len();
            v.resize(start + bytes as usize, 0);
            self.read_chunks_into(&o.chunks[i..j], &mut v[start..])?;
            i = j;
        }
        Ok(v)
    }

    // ---------------------------------------------------------------- writes

    pub fn begin(&self) -> Result<Txn<'_>> {
        // The OS lock taken by `open_local_writer` is advisory; the exclusive manifest create in
        // `commit` is the hard single-writer guarantee and fences any writer that bypasses it.
        // Phase 1.5 (R-5): a transaction assigns versions from the current state, so an earlier
        // publication whose outcome is unknown must be resolved first.
        self.reconcile()?;
        Ok(Txn { store: self, seg: None, seg_index: 0, sealed: Vec::new(), pending: IdMap::default(), records: Vec::new(),
            next_version: HashMap::new(), scratch: Vec::new(), window: Vec::new(), comp_buf: Vec::new(), first_upload: None, poisoned: None })
    }

    // ---------------------------------------------------------------- verify & stats

    pub fn verify(&self, deep: bool) -> Result<VerifyReport> {
        let man_segs = self.state.read().unwrap().manifest.segments.clone();
        let mut rep = VerifyReport { manifest_seq: self.seq(), segments: man_segs.len() as u64, ..Default::default() };
        // Phase 1 closure (D1): deep verify also checks that the catalog's location of every
        // chunk a retained object references is an entry, with the same id, of a verified footer
        // of a live manifest segment. Before, a live process whose in-memory catalog held a
        // wrong location (left by a failed operation of a committed group) verified clean.
        type FooterIndex = Vec<(u64, u32, Hash32)>;
        let results: Vec<Result<(u64, u64, u64, String, FooterIndex)>> = man_segs
            .par_iter()
            .map(|r| {
                let key = segment::segment_key(&r.id);
                let f = self.read_footer(&key, &r.id)?;
                if f.file_len != r.bytes {
                    return Err(Error::corrupt(format!("{key}: size {} != manifest {}", f.file_len, r.bytes)));
                }
                let (mut n, mut ub) = (0u64, 0u64);
                if deep {
                    let mut src = Vec::new();
                    let mut dst = Vec::new();
                    let mut frame_off = u64::MAX;
                    for e in &f.entries {
                        if e.codec == Codec::ZstdGroup {
                            if e.off != frame_off {
                                src.resize(e.clen as usize, 0);
                                dst.resize(e.flen as usize, 0);
                                self.backend.read_at(&key, e.off, &mut src)?;
                                codec::decompress_into(e.codec, &src, &mut dst).map_err(|x| Error::corrupt(format!("{key}@{}: {x}", e.off)))?;
                                frame_off = e.off;
                            }
                            if self.keys.chunk_id(&dst[e.inner as usize..(e.inner + e.ulen) as usize]) != e.id {
                                return Err(Error::corrupt(format!("{key}@{}+{}: chunk hash mismatch", e.off, e.inner)));
                            }
                            n += 1;
                            ub += e.ulen as u64;
                            continue;
                        }
                        src.resize(e.clen as usize, 0);
                        dst.resize(e.ulen as usize, 0);
                        self.backend.read_at(&key, e.off, &mut src)?;
                        codec::decompress_into(e.codec, &src, &mut dst).map_err(|x| Error::corrupt(format!("{key}@{}: {x}", e.off)))?;
                        if self.keys.chunk_id(&dst) != e.id {
                            return Err(Error::corrupt(format!("{key}@{}: chunk hash mismatch", e.off)));
                        }
                        n += 1;
                        ub += e.ulen as u64;
                    }
                }
                let idx: FooterIndex = if deep {
                    let mut v: FooterIndex = f.entries.iter().map(|e| (e.off, e.inner, e.id)).collect();
                    v.sort_unstable_by_key(|x| (x.0, x.1));
                    v
                } else {
                    Vec::new()
                };
                Ok((n, ub, f.file_len, key, idx))
            })
            .collect();
        let mut footers: HashMap<String, FooterIndex> = HashMap::new();
        for r in results {
            match r {
                Ok((n, ub, _, key, idx)) => {
                    rep.chunks_verified += n;
                    rep.bytes_verified += ub;
                    footers.insert(key, idx);
                }
                Err(e) => rep.errors.push(e.to_string()),
            }
        }
        let mut seen_loc = crate::hash::IdSet::default();
        // Object-level invariants: every referenced chunk exists; roots recompute.
        let st = self.state.read().unwrap();
        for m in st.objects.values() {
            for o in m.values().flatten() {
                rep.object_versions += 1;
                if o.deleted {
                    continue;
                }
                let mut h = self.keys.object_hasher();
                for c in o.chunks.iter() {
                    match st.chunks.get(&c.id) {
                        Some(l) if l.ulen == c.len => {
                            if deep && seen_loc.insert(c.id) {
                                let seg = &st.segs[l.seg as usize];
                                let ok = footers.get(&**seg).is_some_and(|idx| {
                                    idx.binary_search_by_key(&(l.off, l.inner), |x| (x.0, x.1)).is_ok_and(|i| idx[i].2 == c.id)
                                });
                                // A segment whose footer failed verification is already an error.
                                if !ok && footers.contains_key(&**seg) {
                                    rep.errors.push(format!("{}/{} v{}: catalog location of chunk {:?} ({seg}@{}+{}) is not in that segment's footer", o.ns, o.key, o.version, c.id, l.off, l.inner));
                                } else if !ok && !man_segs.iter().any(|r| segment::segment_key(&r.id) == **seg) {
                                    rep.errors.push(format!("{}/{} v{}: chunk {:?} is located in {seg}, which is not a live manifest segment", o.ns, o.key, o.version, c.id));
                                }
                            }
                        }
                        _ => rep.errors.push(format!("{}/{} v{}: bad chunk ref {:?}", o.ns, o.key, o.version, c.id)),
                    }
                    h.push(&c.id, c.len);
                }
                if h.finish() != o.root {
                    rep.errors.push(format!("{}/{} v{}: root mismatch", o.ns, o.key, o.version));
                }
            }
        }
        drop(st);
        let live: std::collections::HashSet<String> = man_segs.iter().map(|r| segment::segment_key(&r.id)).collect();
        for k in self.backend.list("seg/")? {
            if !live.contains(&k) {
                rep.orphans.push(k);
            }
        }
        rep.warnings = self.warnings();
        Ok(rep)
    }

    pub fn stats(&self) -> Result<StoreStats> {
        let st = self.state.read().unwrap();
        let mut s = StoreStats { manifest_seq: st.manifest.seq, segments: st.manifest.segments.len() as u64, ..Default::default() };
        for r in &st.manifest.segments {
            s.segment_bytes += r.bytes;
        }
        for l in st.chunks.values() {
            s.unique_chunks += 1;
            s.unique_chunk_bytes += l.ulen as u64;
            if l.codec != Codec::ZstdGroup || l.inner == 0 {
                s.stored_frame_bytes += l.clen as u64;
            }
        }
        for (ns, m) in &st.objects {
            s.namespaces += 1;
            let mut nsb = 0;
            for v in m.values() {
                for o in v.iter().filter(|o| !o.deleted) {
                    s.versions += 1;
                    s.logical_bytes_all_versions += o.size;
                }
                if let Some(o) = v.last().filter(|o| !o.deleted) {
                    s.objects += 1;
                    s.logical_bytes_latest += o.size;
                    nsb += o.size;
                }
            }
            s.per_namespace.insert(ns.clone(), nsb);
        }
        drop(st);
        s.manifest_bytes = self.backend.size(&manifest::manifest_key(s.manifest_seq)).unwrap_or(0);
        s.physical_bytes = s.segment_bytes + s.manifest_bytes + self.backend.size(CONFIG_KEY).unwrap_or(0);
        s.metadata_bytes = s.physical_bytes - s.stored_frame_bytes;
        let ratio = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f64 / b as f64 };
        s.dedup_ratio = ratio(s.logical_bytes_all_versions, s.unique_chunk_bytes);
        s.compression_ratio = ratio(s.unique_chunk_bytes, s.stored_frame_bytes);
        s.total_ratio = ratio(s.logical_bytes_all_versions, s.physical_bytes);
        Ok(s)
    }
}

/// Phase 1.5 (R-9): what the store occupies on its backend, split into what the current
/// state needs (`live_bytes`: the segments the newest manifest lists, that manifest, the newest
/// catalog checkpoint and the config) and everything else (`obsolete_bytes`: superseded
/// manifests and checkpoints, segments no manifest lists any more, and segments written for a
/// commit that was never published). Obsolete bytes are reclaimable by `gc` once outside its
/// retention (`keep_manifests`, pins, grace).
#[derive(Debug, Default, Clone, Serialize)]
pub struct Footprint {
    pub total_bytes: u64,
    pub live_bytes: u64,
    pub obsolete_bytes: u64,
    pub manifests: u64,
    pub manifest_bytes: u64,
    pub segment_files: u64,
    pub checkpoints: u64,
}

impl Store {
    /// Phase 1.5 (R-9): measure the backend footprint (one listing per prefix, one size
    /// request per object). Read-only; safe to call concurrently with any writer.
    pub fn footprint(&self) -> Result<Footprint> {
        let (latest, live): (u64, std::collections::HashSet<String>) = {
            let st = self.state.read().unwrap();
            (st.manifest.seq, st.manifest.segments.iter().map(|r| segment::segment_key(&r.id)).collect())
        };
        let mut f = Footprint::default();
        let size = |k: &str| self.backend.size(k).unwrap_or(0);
        let ckpts: Vec<String> = self.backend.list("ckpt/")?;
        let newest_ckpt = ckpts.iter().max().cloned();
        for k in self.backend.list("manifest/")? {
            let b = size(&k);
            f.manifests += 1;
            f.manifest_bytes += b;
            f.total_bytes += b;
            if manifest::parse_seq(&k) == Some(latest) { f.live_bytes += b } else { f.obsolete_bytes += b }
        }
        for k in self.backend.list("seg/")? {
            let b = size(&k);
            f.segment_files += 1;
            f.total_bytes += b;
            if live.contains(&k) { f.live_bytes += b } else { f.obsolete_bytes += b }
        }
        for k in &ckpts {
            let b = size(k);
            f.checkpoints += 1;
            f.total_bytes += b;
            if Some(k) == newest_ckpt.as_ref() { f.live_bytes += b } else { f.obsolete_bytes += b }
        }
        let c = size(CONFIG_KEY);
        f.total_bytes += c;
        f.live_bytes += c;
        Ok(f)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct VerifyReport {
    pub manifest_seq: u64,
    pub segments: u64,
    pub chunks_verified: u64,
    pub bytes_verified: u64,
    pub object_versions: u64,
    pub errors: Vec<String>,
    pub orphans: Vec<String>,
    pub warnings: Vec<String>,
}

/// Result of [`Store::scan_references`].
#[derive(Debug, Default, Serialize)]
pub struct ReferenceScan {
    pub manifest_seq: u64,
    pub segments: u64,
    pub put_records: u64,
    pub unreadable_segments: Vec<String>,
    /// Every object version that references a chunk absent from the segments before it.
    pub dangling: Vec<DanglingRef>,
}

#[derive(Debug, Default, Serialize)]
pub struct DanglingRef {
    pub ns: String,
    pub key: String,
    pub version: u64,
    pub seq: u64,
    pub missing_chunks: u64,
    pub chunks: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct StoreStats {
    pub manifest_seq: u64,
    pub namespaces: u64,
    pub objects: u64,
    pub versions: u64,
    pub logical_bytes_latest: u64,
    pub logical_bytes_all_versions: u64,
    pub unique_chunks: u64,
    pub unique_chunk_bytes: u64,
    pub stored_frame_bytes: u64,
    pub segments: u64,
    pub segment_bytes: u64,
    pub manifest_bytes: u64,
    /// Everything on durable storage: segments (frames + footers + records) + manifest + config.
    pub physical_bytes: u64,
    /// physical − compressed frame payload (index, records, manifest, config).
    pub metadata_bytes: u64,
    pub dedup_ratio: f64,
    pub compression_ratio: f64,
    /// logical bytes (all versions) / physical bytes, all overhead included.
    pub total_ratio: f64,
    pub per_namespace: BTreeMap<String, u64>,
}

#[derive(Clone, Copy)]
struct PendingLoc {
    seg_local: u32,
    off: u64,
    clen: u32,
    ulen: u32,
    codec: Codec,
    inner: u32,
    flen: u32,
}

/// One in-memory object for [`Txn::put_batch`].
/// One operation of a group commit ([`Store::commit_group`]).
pub enum GroupOp<'a> {
    Put { ns: &'a str, key: &'a str, data: &'a [u8], meta: Vec<(String, String)> },
    /// Delete the latest version; `NotFound` if the key has no live committed version.
    Delete { ns: &'a str, key: &'a str },
}

/// A successful operation of a group commit; it is published iff the group's commit is `Ok`.
#[derive(Debug, Clone)]
pub enum GroupOk {
    Put(PutStats),
    Deleted(u64),
}

/// Result of [`Store::commit_group`].
#[derive(Debug)]
pub struct GroupResult {
    /// Per operation, in input order. An `Err` is never published (whatever `commit` says).
    pub ops: Vec<Result<GroupOk>>,
    /// The group's publication. On `Err`, no `Ok` operation above is published either, except
    /// that `Indeterminate` leaves them unknown until reconciled.
    pub commit: Result<CommitInfo>,
    /// Transactions started: 1 when no operation failed after staging began.
    pub attempts: u32,
}

impl Store {
    /// Group commit with per-operation isolation (Phase 1 closure, invariant S-T1).
    ///
    /// All operations are staged into one transaction and published by one manifest. An
    /// operation that fails before staging (invalid key, missing key for a delete) is reported
    /// and the transaction continues. An operation that fails *after* staging began (I/O error,
    /// a segment that could not be published, ENOSPC) poisons the transaction: the open segment
    /// writer, the sealed segments and the staged-chunk map may all hold state that only that
    /// operation's failure explains, and earlier operations may have staged chunks into a
    /// segment that is now lost. The transaction is therefore dropped (nothing published), the
    /// failed operation is excluded with its error, and the remaining operations are staged
    /// again from scratch in a fresh transaction. No operation ever sees another operation's
    /// staged chunks, deduplication entries or versions from a failed attempt.
    ///
    /// At most `max_attempts` transactions are started; when they are exhausted the remaining
    /// operations are answered `Aborted`. The success path stages each operation exactly once
    /// and copies nothing.
    pub fn commit_group(&self, ops: &[GroupOp<'_>], max_attempts: u32) -> GroupResult {
        let n = ops.len();
        let mut failed: Vec<Option<Error>> = Vec::new();
        let mut attempts = 0u32;
        while attempts < max_attempts.max(1) {
            attempts += 1;
            let mut tx = match self.begin() {
                Ok(t) => t,
                Err(e) => return Self::group_result(failed, Vec::new(), n, Err(e), attempts),
            };
            let mut results: Vec<Result<GroupOk>> = Vec::with_capacity(n);
            let mut poisoned = false;
            for (i, op) in ops.iter().enumerate() {
                if failed.get(i).is_some_and(Option::is_some) {
                    results.push(Err(Error::Aborted("group commit: excluded earlier".into())));
                    continue;
                }
                let r = match op {
                    GroupOp::Put { ns, key, data, meta } => tx.put_bytes(ns, key, data, meta.clone()).map(GroupOk::Put),
                    GroupOp::Delete { ns, key } => match self.head(ns, key, Selector::Latest) {
                        Ok(_) => tx.delete(ns, key).map(GroupOk::Deleted),
                        Err(e) => Err(e),
                    },
                };
                match r {
                    Ok(v) => results.push(Ok(v)),
                    Err(e) => {
                        if tx.is_poisoned() {
                            if failed.is_empty() {
                                failed.resize_with(n, || None);
                            }
                            failed[i] = Some(e);
                            poisoned = true;
                            break;
                        }
                        results.push(Err(e));
                    }
                }
            }
            if poisoned {
                // Record any pre-staging errors seen on this attempt before dropping the poisoned txn.
                for (i, r) in results.into_iter().enumerate() {
                    if let Err(e) = r {
                        if failed[i].is_none() {
                            failed[i] = Some(e);
                        }
                    }
                }
                drop(tx); // nothing published; retry the others from scratch
                continue;
            }
            let commit = tx.commit();
            if failed.is_empty() {
                return GroupResult { ops: results, commit, attempts };
            }
            return Self::group_result(failed, results, n, commit, attempts);
        }
        if failed.is_empty() {
            failed.resize_with(n, || None);
        }
        for f in failed.iter_mut().filter(|f| f.is_none()) {
            *f = Some(Error::Aborted("group commit: retry budget exhausted after failed operations; nothing was published".into()));
        }
        Self::group_result(failed, Vec::new(), n, Err(Error::Aborted("group commit: retry budget exhausted".into())), attempts)
    }

    fn group_result(mut failed: Vec<Option<Error>>, mut results: Vec<Result<GroupOk>>, n: usize, commit: Result<CommitInfo>, attempts: u32) -> GroupResult {
        failed.resize_with(n, || None);
        results.resize_with(n, || Err(Error::Aborted("group commit: not staged; nothing was published".into())));
        let ops = failed
            .into_iter()
            .zip(results)
            .map(|(f, r)| match f {
                Some(e) => Err(e),
                None => r,
            })
            .collect();
        GroupResult { ops, commit, attempts }
    }
}

pub struct BatchItem<'a> {
    pub key: &'a str,
    pub data: &'a [u8],
    pub meta: Vec<(String, String)>,
}

pub struct Txn<'a> {
    store: &'a Store,
    seg: Option<(SegmentWriter, PathBuf)>,
    seg_index: u32,
    sealed: Vec<(String, u64, u64)>,
    pending: IdMap<PendingLoc>,
    records: Vec<Record>,
    next_version: HashMap<(String, String), u64>,
    scratch: Vec<(usize, usize)>,
    window: Vec<u8>,
    comp_buf: Vec<u8>,
    first_upload: Option<std::time::Instant>,
    /// Phase 1 closure (D1): set when an operation failed after it began staging data. The
    /// staged chunk map, the open segment writer and the sealed list may then disagree (a frame
    /// half-written, a segment that was never published), so every later operation and `commit`
    /// return `Aborted` and nothing of this transaction is ever published.
    poisoned: Option<String>,
}

impl Drop for Txn<'_> {
    fn drop(&mut self) {
        if let Some((_, p)) = self.seg.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl<'a> Txn<'a> {
    fn check_poisoned(&self) -> Result<()> {
        match &self.poisoned {
            Some(why) => Err(Error::Aborted(format!("transaction poisoned by an earlier failed operation ({why}); nothing was published, retry in a new transaction"))),
            None => Ok(()),
        }
    }

    /// Record a failure that happened after staging began (D1).
    fn poison<T>(&mut self, r: Result<T>) -> Result<T> {
        if let Err(e) = &r {
            if self.poisoned.is_none() {
                self.poisoned = Some(e.to_string());
            }
        }
        r
    }

    fn version_for(&mut self, ns: &str, key: &str) -> u64 {
        let k = (ns.to_string(), key.to_string());
        let v = match self.next_version.get(&k) {
            Some(v) => *v,
            None => self.store.state.read().unwrap().latest_version(ns, key) + 1,
        };
        self.next_version.insert(k, v + 1);
        v
    }

    fn writer(&mut self) -> Result<&mut SegmentWriter> {
        if self.seg.is_none() {
            let p = self.store.backend.staging_dir().join(format!("{}-{}.nseg.tmp", self.store.writer_id, rand::random::<u64>()));
            self.seg = Some((SegmentWriter::create(&p)?, p));
        }
        Ok(&mut self.seg.as_mut().unwrap().0)
    }

    fn seal(&mut self, records: &[u8]) -> Result<()> {
        if self.seg.is_none() {
            self.writer()?;
        }
        let (w, _) = self.seg.take().unwrap();
        let n = w.len() as u64;
        let (path, id, len) = w.finish(records)?;
        if let Err(e) = self.store.backend.put_file(&segment::segment_key(&id), &path) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        crate::iostat::wrote(crate::iostat::Cat::SegCommit, len, true);
        self.first_upload.get_or_insert_with(std::time::Instant::now);
        self.sealed.push((id, len, n));
        self.seg_index += 1;
        Ok(())
    }

    /// Store `src` as the next version of `ns/key`. Memory is bounded by the chunker window
    /// (16 MiB) plus compressed output of one batch, independent of object size.
    ///
    /// An invalid namespace or key is refused before any work and leaves the transaction usable.
    /// Any later failure (I/O, a segment that cannot be published) poisons the transaction: see
    /// [`Txn::commit`].
    pub fn put(&mut self, ns: &str, key: &str, src: &mut dyn Read, meta: Vec<(String, String)>) -> Result<PutStats> {
        keys::validate_ns(ns)?;
        keys::validate_key(key)?;
        self.check_poisoned()?;
        let r = self.put_staged(ns, key, src, meta);
        self.poison(r)
    }

    fn stage_chunk_slices(
        &mut self,
        buf: &[u8],
        batch: &[(usize, usize)],
        level: i32,
        probe: bool,
        st: &mut PutStats,
        refs: &mut Vec<ChunkRef>,
        root: &mut crate::hash::ObjectRootHasher,
    ) -> Result<()> {
        let store: &'a Store = self.store;
        let cfg = &store.cfg;
        if batch.len() == 1 {
            let (s, l) = batch[0];
            let slice = &buf[s..s + l];
            let id = store.keys.chunk_id(slice);
            let is_new = !self.pending.contains_key(&id) && !store.state.read().unwrap().chunks.contains_key(&id);
            if is_new {
                let mut comp = std::mem::take(&mut self.comp_buf);
                let c = codec::compress(slice, level, probe, &mut comp);
                let data: &[u8] = if c == Codec::Raw { slice } else { &comp };
                let seg_local = self.seg_index;
                let res = (|| -> Result<()> {
                    crate::fault::hit("store.txn.stage_chunk")?;
                    let w = self.writer()?;
                    let off = w.append(id, c, data, l as u32)?;
                    let full = w.frame_bytes() >= cfg.segment_target;
                    self.pending.insert(id, PendingLoc { seg_local, off, clen: data.len() as u32, ulen: l as u32, codec: c, inner: 0, flen: l as u32 });
                    st.new_chunks += 1;
                    st.new_bytes += l as u64;
                    st.stored_bytes += data.len() as u64;
                    if full {
                        self.seal(&[])?;
                    }
                    Ok(())
                })();
                self.comp_buf = comp;
                res?;
            }
            refs.push(ChunkRef { id, len: l as u32 });
            root.push(&id, l as u32);
            st.size += l as u64;
            return Ok(());
        }
        let keys = &store.keys;
        let ids: Vec<Hash32> = batch.par_iter().map(|&(s, l)| keys.chunk_id(&buf[s..s + l])).collect();
        // Decide which chunks are new (first occurrence, not committed, not staged).
        let mut todo: Vec<usize> = Vec::new();
        {
            let committed = store.state.read().unwrap();
            let mut seen = crate::hash::IdSet::default();
            for (i, id) in ids.iter().enumerate() {
                if !committed.chunks.contains_key(id) && !self.pending.contains_key(id) && seen.insert(*id) {
                    todo.push(i);
                }
            }
        }
        let compressed: Vec<(Codec, Vec<u8>)> = if todo.len() <= 1 {
            todo.iter()
                .map(|&i| {
                    let (s, l) = batch[i];
                    let mut out = Vec::new();
                    let c = codec::compress(&buf[s..s + l], level, probe, &mut out);
                    (c, out)
                })
                .collect()
        } else {
            todo.par_iter()
                .map(|&i| {
                    let (s, l) = batch[i];
                    let mut out = Vec::new();
                    let c = codec::compress(&buf[s..s + l], level, probe, &mut out);
                    (c, out)
                })
                .collect()
        };
        for (&i, (c, payload)) in todo.iter().zip(compressed) {
            let (s, l) = batch[i];
            let data: &[u8] = if c == Codec::Raw { &buf[s..s + l] } else { &payload };
            let seg_local = self.seg_index;
            crate::fault::hit("store.txn.stage_chunk")?;
            let w = self.writer()?;
            let off = w.append(ids[i], c, data, l as u32)?;
            let full = w.frame_bytes() >= cfg.segment_target;
            self.pending.insert(ids[i], PendingLoc { seg_local, off, clen: data.len() as u32, ulen: l as u32, codec: c, inner: 0, flen: l as u32 });
            st.new_chunks += 1;
            st.new_bytes += l as u64;
            st.stored_bytes += data.len() as u64;
            if full {
                self.seal(&[])?;
            }
        }
        for (i, &(_, l)) in batch.iter().enumerate() {
            refs.push(ChunkRef { id: ids[i], len: l as u32 });
            root.push(&ids[i], l as u32);
            st.size += l as u64;
        }
        Ok(())
    }

    fn finish_put(
        &mut self,
        ns: &str,
        key: &str,
        meta: Vec<(String, String)>,
        refs: Vec<ChunkRef>,
        root: crate::hash::ObjectRootHasher,
        mut st: PutStats,
    ) -> Result<PutStats> {
        let store: &'a Store = self.store;
        st.chunks = refs.len() as u64;
        let root = root.finish();
        st.root = root.to_hex();
        if !self.next_version.contains_key(&(ns.to_string(), key.to_string())) {
            if let Ok(cur) = store.head(ns, key, Selector::Latest) {
                if cur.root == root && cur.meta == meta {
                    st.version = cur.version;
                    st.unchanged = true;
                    return Ok(st);
                }
            }
        }
        st.version = self.version_for(ns, key);
        self.records.push(Record::Put(PutRecord { ns: ns.into(), key: key.into(), version: st.version, ts_ms: now_ms(), size: st.size, root, chunks: refs.into(), meta, orig_seq: None }));
        Ok(st)
    }

    fn put_staged(&mut self, ns: &str, key: &str, src: &mut dyn Read, meta: Vec<(String, String)>) -> Result<PutStats> {
        let store: &'a Store = self.store;
        let (chunk_params, level, _) = store.policy(ns);
        let probe = store.cfg.entropy_probe;
        let mut chunker = StreamChunker::with_buffer(src, chunk_params, 16 << 20, std::mem::take(&mut self.window));
        let mut root = store.keys.object_hasher();
        let mut refs: Vec<ChunkRef> = Vec::new();
        let mut st = PutStats::default();
        let mut batch = std::mem::take(&mut self.scratch);
        let res = (|| -> Result<()> {
            loop {
                let end = chunker.next_batch(&mut batch)?;
                if batch.is_empty() {
                    break;
                }
                self.stage_chunk_slices(&chunker.buf, &batch, level, probe, &mut st, &mut refs, &mut root)?;
                chunker.consume(end);
            }
            Ok(())
        })();
        self.scratch = batch;
        self.window = chunker.into_buffer();
        res?;
        self.finish_put(ns, key, meta, refs, root, st)
    }

    fn put_bytes_staged(&mut self, ns: &str, key: &str, data: &[u8], meta: Vec<(String, String)>) -> Result<PutStats> {
        let store: &'a Store = self.store;
        let (chunk_params, level, _) = store.policy(ns);
        let probe = store.cfg.entropy_probe;
        let mut root = store.keys.object_hasher();
        let mut refs: Vec<ChunkRef> = Vec::new();
        let mut st = PutStats::default();
        if data.is_empty() {
            return self.finish_put(ns, key, meta, refs, root, st);
        }
        if data.len() <= chunk_params.min as usize {
            // FastCDC v2020 (fastcdc 5.0.0 src/v2020/mod.rs:379-382) returns the entire slice as
            // one chunk whenever `len <= min_size`. Stage the borrowed slice directly without
            // allocating a 16 MiB streaming window or copying the input.
            let single = [(0usize, data.len())];
            self.stage_chunk_slices(data, &single, level, probe, &mut st, &mut refs, &mut root)?;
            return self.finish_put(ns, key, meta, refs, root, st);
        }
        // Larger in-memory slices: chunk directly from the borrowed slice in bounded <=16 MiB
        // batches so compressed output memory stays bounded without allocating/copying a 16 MiB
        // streaming window.
        let mut batch = std::mem::take(&mut self.scratch);
        let res = (|| -> Result<()> {
            const BATCH_BYTES: usize = 16 << 20;
            let cdc = fastcdc::v2020::FastCDC::with_level(
                data,
                chunk_params.min as usize,
                chunk_params.avg as usize,
                chunk_params.max as usize,
                fastcdc::v2020::Normalization::Level1,
            );
            let mut pos = 0usize;
            while pos < data.len() {
                batch.clear();
                let mut acc = 0usize;
                while pos < data.len() && (acc < BATCH_BYTES || batch.is_empty()) {
                    let (_, end) = cdc.cut(pos, data.len() - pos);
                    let len = end - pos;
                    batch.push((pos, len));
                    acc += len;
                    pos = end;
                }
                self.stage_chunk_slices(data, &batch, level, probe, &mut st, &mut refs, &mut root)?;
            }
            Ok(())
        })();
        self.scratch = batch;
        res?;
        self.finish_put(ns, key, meta, refs, root, st)
    }

    /// Store many in-memory objects of one namespace as the next versions of their keys, using all
    /// cores *across* objects: chunk+hash in parallel per object, serial dedup (cheap), parallel
    /// compression of the new chunks, serial append in input order. Results are identical to calling
    /// `put` for each item in order, except that namespaces with `group_bytes > 0` compress runs of
    /// new chunks from the same key directory as shared-context frames. Callers bound memory by
    /// bounding the batch (the CLI uses ≤ 64 MiB windows).
    pub fn put_batch(&mut self, ns: &str, items: &[BatchItem<'_>]) -> Result<Vec<PutStats>> {
        keys::validate_ns(ns)?;
        for it in items {
            keys::validate_key(it.key)?;
        }
        self.check_poisoned()?;
        let r = self.put_batch_staged(ns, items);
        self.poison(r)
    }

    fn put_batch_staged(&mut self, ns: &str, items: &[BatchItem<'_>]) -> Result<Vec<PutStats>> {
        let store: &'a Store = self.store;
        let (params, level, group_bytes) = store.policy(ns);
        let probe = store.cfg.entropy_probe;
        let keys_ = &store.keys;
        // 1. parallel: chunk + keyed hash per object
        let planned: Vec<Vec<(usize, usize, Hash32)>> = items
            .par_iter()
            .map(|it| crate::chunker::chunk_all(it.data, params).into_iter().map(|(o, l)| (o, l, keys_.chunk_id(&it.data[o..o + l]))).collect())
            .collect();
        // 2. serial dedup against committed ∪ staged ∪ earlier in this batch
        let mut todo: Vec<(usize, usize)> = Vec::new(); // (item, chunk)
        {
            let committed = store.state.read().unwrap();
            let mut seen = crate::hash::IdSet::default();
            for (ii, pl) in planned.iter().enumerate() {
                for (ci, &(_, _, id)) in pl.iter().enumerate() {
                    if !committed.chunks.contains_key(&id) && !self.pending.contains_key(&id) && seen.insert(id) {
                        todo.push((ii, ci));
                    }
                }
            }
        }
        // 3. units: runs of consecutive new chunks sharing a key directory, ≤ group_bytes decoded
        let dir_of = |k: &str| k.rfind('/').map(|i| &k[..i]).unwrap_or("").to_string();
        let mut units: Vec<Vec<usize>> = Vec::new(); // indices into `todo`
        if group_bytes > 0 {
            let mut cur: Vec<usize> = Vec::new();
            let mut cur_dir = String::new();
            let mut cur_bytes = 0usize;
            for (t, &(ii, ci)) in todo.iter().enumerate() {
                let l = planned[ii][ci].1;
                let d = dir_of(items[ii].key);
                if !cur.is_empty() && (d != cur_dir || cur_bytes + l > group_bytes as usize) {
                    units.push(std::mem::take(&mut cur));
                    cur_bytes = 0;
                }
                cur_dir = d;
                cur_bytes += l;
                cur.push(t);
            }
            if !cur.is_empty() {
                units.push(cur);
            }
        } else {
            units.extend((0..todo.len()).map(|t| vec![t]));
        }
        // 4. parallel compression of units
        enum Packed {
            Group(Vec<u8>),
            Each(Vec<(Codec, Vec<u8>)>),
        }
        let packed: Vec<Packed> = units
            .par_iter()
            .map(|u| {
                let slice = |t: usize| {
                    let (ii, ci) = todo[t];
                    let (o, l, _) = planned[ii][ci];
                    &items[ii].data[o..o + l]
                };
                if group_bytes > 0 && u.len() > 1 {
                    let mut cat = Vec::with_capacity(u.iter().map(|&t| slice(t).len()).sum());
                    for &t in u {
                        cat.extend_from_slice(slice(t));
                    }
                    let mut out = Vec::new();
                    if codec::compress_group(&cat, level, &mut out) {
                        return Packed::Group(out);
                    }
                }
                Packed::Each(
                    u.iter()
                        .map(|&t| {
                            let mut out = Vec::new();
                            let c = codec::compress(slice(t), level, probe, &mut out);
                            (c, out)
                        })
                        .collect(),
                )
            })
            .collect();
        // 5. serial append (order = input order => deterministic segments)
        let mut stored_of: HashMap<(usize, usize), (bool, usize)> = HashMap::new(); // (item,chunk) -> (new, stored bytes share)
        for (u, pk) in units.iter().zip(packed) {
            match pk {
                Packed::Group(payload) => {
                    let members: Vec<(Hash32, u32)> = u.iter().map(|&t| { let (ii, ci) = todo[t]; (planned[ii][ci].2, planned[ii][ci].1 as u32) }).collect();
                    let seg_local = self.seg_index;
                    let w = self.writer()?;
                    let (off, flen) = w.append_group(&members, &payload)?;
                    let full = w.frame_bytes() >= store.cfg.segment_target;
                    let mut inner = 0u32;
                    for (k, &t) in u.iter().enumerate() {
                        let (id, l) = members[k];
                        self.pending.insert(id, PendingLoc { seg_local, off, clen: payload.len() as u32, ulen: l, codec: Codec::ZstdGroup, inner, flen });
                        inner += l;
                        stored_of.insert(todo[t], (true, payload.len() * l as usize / flen as usize));
                    }
                    if full {
                        self.seal(&[])?;
                    }
                }
                Packed::Each(v) => {
                    for (&t, (c, payload)) in u.iter().zip(v) {
                        let (ii, ci) = todo[t];
                        let (o, l, id) = planned[ii][ci];
                        let data: &[u8] = if c == Codec::Raw { &items[ii].data[o..o + l] } else { &payload };
                        let seg_local = self.seg_index;
                        let w = self.writer()?;
                        let off = w.append(id, c, data, l as u32)?;
                        let full = w.frame_bytes() >= store.cfg.segment_target;
                        self.pending.insert(id, PendingLoc { seg_local, off, clen: data.len() as u32, ulen: l as u32, codec: c, inner: 0, flen: l as u32 });
                        stored_of.insert((ii, ci), (true, data.len()));
                        if full {
                            self.seal(&[])?;
                        }
                    }
                }
            }
        }
        // 6. per-object records
        let mut out = Vec::with_capacity(items.len());
        for (ii, it) in items.iter().enumerate() {
            let mut st = PutStats::default();
            let mut root = keys_.object_hasher();
            let mut refs: Vec<ChunkRef> = Vec::with_capacity(planned[ii].len());
            for (ci, &(_, l, id)) in planned[ii].iter().enumerate() {
                refs.push(ChunkRef { id, len: l as u32 });
                root.push(&id, l as u32);
                st.size += l as u64;
                if let Some(&(_, bytes)) = stored_of.get(&(ii, ci)) {
                    st.new_chunks += 1;
                    st.new_bytes += l as u64;
                    st.stored_bytes += bytes as u64;
                }
            }
            st.chunks = refs.len() as u64;
            let root = root.finish();
            st.root = root.to_hex();
            if !self.next_version.contains_key(&(ns.to_string(), it.key.to_string())) {
                if let Ok(cur) = store.head(ns, it.key, Selector::Latest) {
                    if cur.root == root && cur.meta == it.meta {
                        st.version = cur.version;
                        st.unchanged = true;
                        out.push(st);
                        continue;
                    }
                }
            }
            st.version = self.version_for(ns, it.key);
            self.records.push(Record::Put(PutRecord { ns: ns.into(), key: it.key.into(), version: st.version, ts_ms: now_ms(), size: st.size, root, chunks: refs.into(), meta: it.meta.clone(), orig_seq: None }));
            out.push(st);
        }
        Ok(out)
    }

    /// Store files of one namespace in input order, reading and processing them in bounded windows
    /// (`window` bytes of file data in memory at once). Files above 16 MiB are streamed through `put`.
    pub fn put_files(&mut self, ns: &str, files: &[(String, PathBuf)], window: usize) -> Result<Vec<PutStats>> {
        const BIG: u64 = 16 << 20;
        let mut out = Vec::with_capacity(files.len());
        let mut i = 0;
        while i < files.len() {
            let size = std::fs::metadata(&files[i].1)?.len();
            if size > BIG {
                out.push(self.put(ns, &files[i].0, &mut File::open(&files[i].1)?, vec![])?);
                i += 1;
                continue;
            }
            let (mut j, mut bytes) = (i, 0u64);
            while j < files.len() && bytes < window as u64 {
                let sz = std::fs::metadata(&files[j].1)?.len();
                if sz > BIG {
                    break;
                }
                bytes += sz;
                j += 1;
            }
            let datas: Vec<std::io::Result<Vec<u8>>> = files[i..j].par_iter().map(|(_, p)| std::fs::read(p)).collect();
            let datas: Vec<Vec<u8>> = datas.into_iter().collect::<std::io::Result<_>>()?;
            let items: Vec<BatchItem> = files[i..j].iter().zip(&datas).map(|((k, _), d)| BatchItem { key: k, data: d, meta: Vec::new() }).collect();
            out.extend(self.put_batch(ns, &items)?);
            i = j;
        }
        Ok(out)
    }

    pub fn put_bytes(&mut self, ns: &str, key: &str, data: &[u8], meta: Vec<(String, String)>) -> Result<PutStats> {
        keys::validate_ns(ns)?;
        keys::validate_key(key)?;
        self.check_poisoned()?;
        let r = self.put_bytes_staged(ns, key, data, meta);
        self.poison(r)
    }

    pub fn delete(&mut self, ns: &str, key: &str) -> Result<u64> {
        keys::validate_ns(ns)?;
        keys::validate_key(key)?;
        self.check_poisoned()?;
        let v = self.version_for(ns, key);
        self.records.push(Record::Delete { ns: ns.into(), key: key.into(), version: v, ts_ms: now_ms(), orig_seq: None });
        Ok(v)
    }

    /// Name the state as of the commit preceding this transaction (O(1), no data copied).
    pub fn snapshot(&mut self, name: &str) -> Result<()> {
        keys::validate_ns(name)?;
        self.check_poisoned()?;
        self.records.push(Record::Snapshot { name: name.into(), seq: self.store.seq(), ts_ms: now_ms() });
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Whether an earlier operation failed after staging began; such a transaction can only be
    /// dropped (D1).
    pub fn is_poisoned(&self) -> bool {
        self.poisoned.is_some()
    }

    /// Durably commit. Returns only after the manifest is published (see module docs).
    ///
    /// A poisoned transaction (an operation failed after staging began) returns `Aborted` and
    /// publishes nothing (Phase 1 closure, D1).
    pub fn commit(mut self) -> Result<CommitInfo> {
        self.check_poisoned()?;
        if self.records.is_empty() && self.seg.is_none() && self.sealed.is_empty() {
            return Ok(CommitInfo { seq: self.store.seq(), ..Default::default() });
        }
        let records = record::encode(&self.records);
        self.seal(&records)?;
        if self.first_upload.map(|t| t.elapsed() > self.store.lease).unwrap_or(false) {
            return Err(Error::Conflict("writer lease expired: segments uploaded by this transaction may have been garbage-collected; retry".into()));
        }
        // Take the base manifest and validate the transaction against the *same* state snapshot.
        // Dedup decisions were made against the state at put time; if a compaction (or any
        // non-append manifest transition) has since dropped a chunk this transaction references,
        // publishing would commit a dangling reference that makes the store unopenable (audit A3).
        // Fail before publication instead: nothing becomes visible and the caller can retry.
        let base = {
            let st = self.store.state.read().unwrap();
            for r in &self.records {
                if let Record::Put(p) = r {
                    if let Some(c) = p.chunks.iter().find(|c| !st.chunks.contains_key(&c.id) && !self.pending.contains_key(&c.id)) {
                        return Err(Error::Conflict(format!(
                            "{}/{}: deduplicated chunk {:?} is no longer committed (concurrent compaction); retry the transaction",
                            p.ns, p.key, c.id
                        )));
                    }
                }
            }
            st.manifest.clone()
        };
        let seq = base.seq + 1;
        let mut m = base;
        m.seq = seq;
        m.ts_ms = now_ms();
        m.writer = self.store.writer_id.clone();
        for (id, bytes, chunks) in &self.sealed {
            m.segments.push(SegRef { id: id.clone(), bytes: *bytes, chunks: *chunks, seq });
        }
        crate::fault::hit("store.commit.before_manifest")?;
        if self.store.pending.lock().unwrap().is_some() {
            return Err(Error::Aborted("an earlier publication of this store is unresolved; this transaction was not published".into()));
        }
        // Publication, reconciliation of an ambiguous create, and the GC boundary fence
        // (SlateDB RFC 0026) all happen in `publish`. From here on the only possible results are
        // committed (`Ok`), `Aborted` and `Indeterminate` (Phase 1.5, R-5).
        crate::iostat::time(crate::iostat::Phase::CommitPublish, || self.store.publish(&mut m, self.first_upload))?;
        // Acknowledged. Apply to in-memory state (no further I/O can fail the commit).
        let first_seg;
        {
            let mut st = self.store.state.write().unwrap();
            if st.manifest.seq + 1 != seq {
                // The in-memory state moved since `begin` (a refresh on another thread installed
                // this or a later manifest). Load the published state rather than apply on top.
                drop(st);
                let _ = self.store.refresh();
                return Ok(CommitInfo {
                    seq,
                    segments_written: self.sealed.len() as u64,
                    segment_bytes: self.sealed.iter().map(|s| s.1).sum(),
                    records: records.len() as u64,
                });
            }
            first_seg = st.segs.len() as u32;
            for (id, _, _) in &self.sealed {
                let slot = st.segs.len() as u32;
                st.segs.push(Arc::from(segment::segment_key(id)));
                st.slots.push(slot);
            }
            for (id, p) in self.pending.drain() {
                st.chunks.entry(id).or_insert(Loc { seg: first_seg + p.seg_local, off: p.off, clen: p.clen, ulen: p.ulen, codec: p.codec, inner: p.inner, flen: p.flen });
            }
            for r in std::mem::take(&mut self.records) {
                st.apply_record(r, seq).expect("records of a committed txn are valid");
            }
            st.manifest = m;
        }
        Ok(CommitInfo {
            seq,
            segments_written: self.sealed.len() as u64,
            segment_bytes: self.sealed.iter().map(|s| s.1).sum(),
            records: records.len() as u64,
        })
    }
}
