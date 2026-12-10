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
    segs: Vec<Arc<str>>,
    chunks: IdMap<Loc>,
    objects: BTreeMap<String, BTreeMap<String, Vec<Arc<ObjectInfo>>>>,
    snapshots: BTreeMap<String, u64>,
    warnings: Vec<String>,
}

impl State {
    fn apply_segment(&mut self, footer: segment::Footer, seq: u64) -> Result<()> {
        let segno = self.segs.len() as u32;
        self.segs.push(Arc::from(segment::segment_key(&footer.id)));
        for e in &footer.entries {
            self.chunks.entry(e.id).or_insert(Loc { seg: segno, off: e.off, clen: e.clen, ulen: e.ulen, codec: e.codec });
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
                let info = ObjectInfo { ns: p.ns, key: p.key, version: p.version, ts_ms: p.ts_ms, size: p.size, root: p.root,
                    deleted: false, chunks: p.chunks, starts: starts.into(), meta: p.meta, seq };
                self.objects.entry(info.ns.clone()).or_default().entry(info.key.clone()).or_default().push(Arc::new(info));
            }
            Record::Delete { ns, key, version, ts_ms } => {
                let info = ObjectInfo { ns: ns.clone(), key: key.clone(), version, ts_ms, size: 0, root: Hash32::default(), deleted: true,
                    chunks: Arc::from(Vec::new()), starts: Arc::from(Vec::new()), meta: Vec::new(), seq };
                self.objects.entry(ns).or_default().entry(key).or_default().push(Arc::new(info));
            }
            Record::Snapshot { name, seq: s, .. } => {
                self.snapshots.insert(name, s);
            }
        }
        Ok(())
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
        let m0 = Manifest { format: manifest::FORMAT, seq: 0, ts_ms: now_ms(), writer: "init".into(), segments: vec![] };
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
        let cfg: StoreConfig = serde_json::from_slice(&backend.get(CONFIG_KEY)?).map_err(|e| Error::corrupt(format!("config: {e}")))?;
        if cfg.format != manifest::FORMAT {
            return Err(Error::corrupt(format!("unsupported store format {}", cfg.format)));
        }
        cfg.chunk.validate()?;
        let tk = Hash32::from_hex(&cfg.tenant_key).ok_or_else(|| Error::corrupt("bad tenant key"))?;
        let s = Store {
            backend,
            keys: Keys::from_tenant_key(&tk.0),
            cfg,
            state: RwLock::new(State::default()),
            writer_lock: Mutex::new(None),
            verify_reads: true,
            writer_id: format!("{}-{:08x}", std::process::id(), rand::random::<u32>()),
        };
        s.refresh()?;
        Ok(s)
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
        let len = self.backend.size(key)?;
        if len < segment::TRAILER_LEN + 8 {
            return Err(Error::corrupt(format!("{key}: too short")));
        }
        let mut t = vec![0u8; segment::TRAILER_LEN as usize];
        self.backend.read_at(key, len - segment::TRAILER_LEN, &mut t)?;
        let (eo, flen) = segment::parse_trailer(&t, len)?;
        let mut f = vec![0u8; flen as usize];
        self.backend.read_at(key, eo, &mut f)?;
        segment::parse_footer(&f, Some(id)).map_err(|e| Error::corrupt(format!("{key}: {e}")))
    }

    /// Load manifests newer than the current state (readers call this to observe new commits).
    pub fn refresh(&self) -> Result<bool> {
        let (m, skipped) = manifest::load_latest(&*self.backend)?;
        let cur = self.state.read().unwrap().manifest.seq;
        let have = self.state.read().unwrap().segs.len();
        if m.seq == cur && have == m.segments.len() && cur != 0 {
            return Ok(false);
        }
        if m.segments.len() < have {
            return Err(Error::corrupt("manifest lost segments (compaction not supported in format 1)"));
        }
        let new: Vec<&SegRef> = m.segments[have..].iter().collect();
        let footers: Vec<Result<(segment::Footer, u64)>> = new
            .par_iter()
            .map(|r| self.read_footer(&segment::segment_key(&r.id), &r.id).map(|f| (f, r.seq)))
            .collect();
        let mut st = self.state.write().unwrap();
        for f in footers {
            let (f, seq) = f?;
            st.apply_segment(f, seq)?;
        }
        st.warnings = skipped.into_iter().map(|s| format!("ignored invalid manifest {s}")).collect();
        st.manifest = m;
        Ok(true)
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
        Ok(buf[(off - base) as usize..(end - base) as usize].to_vec())
    }

    /// Decode a contiguous run of chunks into `out` (sum of lengths). Adjacent frames within the
    /// same segment are coalesced into one positioned read; frames decode in parallel.
    pub fn read_chunks_into(&self, refs: &[ChunkRef], out: &mut [u8]) -> Result<()> {
        let locs = self.locate(refs)?;
        // Coalesce into runs of physically adjacent frames.
        let mut runs: Vec<(usize, usize)> = Vec::new(); // [i, j)
        let mut i = 0;
        while i < locs.len() {
            let mut j = i + 1;
            let mut span = locs[i].1.clen as u64;
            while j < locs.len() && locs[j].0 == locs[i].0 && locs[j].1.off == locs[j - 1].1.off + locs[j - 1].1.clen as u64 && span < (8 << 20) {
                span += locs[j].1.clen as u64;
                j += 1;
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
        runs.into_par_iter().zip(per_run.into_par_iter()).try_for_each(|((a, b), dsts)| -> Result<()> {
            let (seg, l0) = &locs[a];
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
        })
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
        self.read_to(&o, &mut v)?;
        Ok(v)
    }

    // ---------------------------------------------------------------- writes

    pub fn begin(&self) -> Result<Txn<'_>> {
        // The OS lock taken by `open_local_writer` is advisory; the exclusive manifest create in
        // `commit` is the hard single-writer guarantee and fences any writer that bypasses it.
        Ok(Txn { store: self, seg: None, seg_index: 0, sealed: Vec::new(), pending: IdMap::default(), records: Vec::new(),
            next_version: HashMap::new(), scratch: Vec::new(), window: Vec::new() })
    }

    // ---------------------------------------------------------------- verify & stats

    pub fn verify(&self, deep: bool) -> Result<VerifyReport> {
        let (segs, man_segs) = {
            let st = self.state.read().unwrap();
            (st.segs.clone(), st.manifest.segments.clone())
        };
        let mut rep = VerifyReport { manifest_seq: self.seq(), segments: segs.len() as u64, ..Default::default() };
        let results: Vec<Result<(u64, u64, u64)>> = man_segs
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
                    for e in &f.entries {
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
                Ok((n, ub, f.file_len))
            })
            .collect();
        for r in results {
            match r {
                Ok((n, ub, _)) => {
                    rep.chunks_verified += n;
                    rep.bytes_verified += ub;
                }
                Err(e) => rep.errors.push(e.to_string()),
            }
        }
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
                        Some(l) if l.ulen == c.len => {}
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
        let mut s = StoreStats { manifest_seq: st.manifest.seq, segments: st.segs.len() as u64, ..Default::default() };
        for r in &st.manifest.segments {
            s.segment_bytes += r.bytes;
        }
        for l in st.chunks.values() {
            s.unique_chunks += 1;
            s.unique_chunk_bytes += l.ulen as u64;
            s.stored_frame_bytes += l.clen as u64;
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
}

impl Drop for Txn<'_> {
    fn drop(&mut self) {
        if let Some((_, p)) = self.seg.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl<'a> Txn<'a> {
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
        self.sealed.push((id, len, n));
        self.seg_index += 1;
        Ok(())
    }

    /// Store `src` as the next version of `ns/key`. Memory is bounded by the chunker window
    /// (16 MiB) plus compressed output of one batch, independent of object size.
    pub fn put(&mut self, ns: &str, key: &str, src: &mut dyn Read, meta: Vec<(String, String)>) -> Result<PutStats> {
        keys::validate_ns(ns)?;
        keys::validate_key(key)?;
        let store: &'a Store = self.store;
        let cfg = store.cfg.clone();
        let mut chunker = StreamChunker::with_buffer(src, cfg.chunk, 16 << 20, std::mem::take(&mut self.window));
        let mut root = store.keys.object_hasher();
        let mut refs: Vec<ChunkRef> = Vec::new();
        let mut st = PutStats::default();
        let mut batch = std::mem::take(&mut self.scratch);
        loop {
            let end = chunker.next_batch(&mut batch)?;
            if batch.is_empty() {
                break;
            }
            let buf = &chunker.buf;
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
            let level = cfg.zstd_level;
            let probe = cfg.entropy_probe;
            let compressed: Vec<(Codec, Vec<u8>)> = todo
                .par_iter()
                .map(|&i| {
                    let (s, l) = batch[i];
                    let mut out = Vec::new();
                    let c = codec::compress(&buf[s..s + l], level, probe, &mut out);
                    (c, out)
                })
                .collect();
            for (&i, (c, payload)) in todo.iter().zip(compressed) {
                let (s, l) = batch[i];
                let data: &[u8] = if c == Codec::Raw { &chunker.buf[s..s + l] } else { &payload };
                let seg_local = self.seg_index;
                let w = self.writer()?;
                let off = w.append(ids[i], c, data, l as u32)?;
                let full = w.frame_bytes() >= cfg.segment_target;
                self.pending.insert(ids[i], PendingLoc { seg_local, off, clen: data.len() as u32, ulen: l as u32, codec: c });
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
            chunker.consume(end);
        }
        self.scratch = batch;
        self.window = chunker.into_buffer();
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
        self.records.push(Record::Put(PutRecord { ns: ns.into(), key: key.into(), version: st.version, ts_ms: now_ms(), size: st.size, root, chunks: refs.into(), meta }));
        Ok(st)
    }

    pub fn put_bytes(&mut self, ns: &str, key: &str, data: &[u8], meta: Vec<(String, String)>) -> Result<PutStats> {
        self.put(ns, key, &mut &data[..], meta)
    }

    pub fn delete(&mut self, ns: &str, key: &str) -> Result<u64> {
        keys::validate_ns(ns)?;
        keys::validate_key(key)?;
        let v = self.version_for(ns, key);
        self.records.push(Record::Delete { ns: ns.into(), key: key.into(), version: v, ts_ms: now_ms() });
        Ok(v)
    }

    /// Name the state as of the commit preceding this transaction (O(1), no data copied).
    pub fn snapshot(&mut self, name: &str) -> Result<()> {
        keys::validate_ns(name)?;
        self.records.push(Record::Snapshot { name: name.into(), seq: self.store.seq(), ts_ms: now_ms() });
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Durably commit. Returns only after the manifest is published (see module docs).
    pub fn commit(mut self) -> Result<CommitInfo> {
        if self.records.is_empty() && self.seg.is_none() && self.sealed.is_empty() {
            return Ok(CommitInfo { seq: self.store.seq(), ..Default::default() });
        }
        let records = record::encode(&self.records);
        self.seal(&records)?;
        let base = self.store.state.read().unwrap().manifest.clone();
        let seq = base.seq + 1;
        let mut m = base;
        m.seq = seq;
        m.ts_ms = now_ms();
        m.writer = self.store.writer_id.clone();
        for (id, bytes, chunks) in &self.sealed {
            m.segments.push(SegRef { id: id.clone(), bytes: *bytes, chunks: *chunks, seq });
        }
        if !self.store.backend.create_if_absent(&manifest::manifest_key(seq), &manifest::encode(&m))? {
            return Err(Error::Conflict(format!("manifest {seq} already exists: another writer committed concurrently")));
        }
        // Acknowledged. Apply to in-memory state (no further I/O can fail the commit).
        let first_seg;
        {
            let mut st = self.store.state.write().unwrap();
            first_seg = st.segs.len() as u32;
            for (id, _, _) in &self.sealed {
                st.segs.push(Arc::from(segment::segment_key(id)));
            }
            for (id, p) in self.pending.drain() {
                st.chunks.entry(id).or_insert(Loc { seg: first_seg + p.seg_local, off: p.off, clen: p.clen, ulen: p.ulen, codec: p.codec });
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
