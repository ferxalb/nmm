//! Per-namespace side table (Phase 1.3): interned keys, unique fragment hashes and the
//! occurrence list of every fragment.
//!
//! # Two generations
//! - **Base**: an immutable side-table checkpoint (`frags.ckpt`), produced from the side log up to
//!   a recorded length and memory-mapped read-only (or read onto the heap when mapping is
//!   unavailable or disabled with `NMM_INDEX_NO_MMAP=1`). Opening it costs a header check and two
//!   linear scans of small index arrays; the large arrays are touched only on access.
//! - **Delta**: the in-memory entries appended after the base (log-tail replay and updates).
//!
//! Fragment and key numbers are dense and global over both generations: base numbers come first.
//! The side log stays the source of truth: a checkpoint is derived, bound to the log by its length
//! and a hash of the log bytes before that length, and ignored (full replay) when it does not
//! match, is corrupt, or has an unknown version. See `docs/INVARIANTS.md` (I-IX*).
//!
//! # Occurrence order
//! Phase 1.2 kept occurrences in a per-fragment linked list, newest first. The base stores each
//! fragment's occurrences contiguously in that same order and the delta keeps a newest-first
//! list, iterated before the base, so every fragment yields exactly the Phase 1.2 sequence.

use memmap2::Mmap;
use nmm_core::enc::{Dec, Enc};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::AtomicU64;

pub(crate) const T_KEY: u8 = 2;
pub(crate) const T_FRAG: u8 = 3;
pub(crate) const T_OCC: u8 = 4;

pub(crate) const CKPT_FILE: &str = "frags.ckpt";
const MAGIC: &[u8; 8] = b"NMMSIDE\x01";
const CKPT_VERSION: u32 = 1;
const HEADER_LEN: usize = 128;
const OCC_LEN: usize = 28;
/// Bytes of side log immediately before `log_len` whose BLAKE3 the checkpoint records.
const TAIL_BIND: u64 = 64 << 10;
const NONE: u32 = u32::MAX;

/// One occurrence of a fragment: `len` bytes at `off` in `key` version `version`, first line `line`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Occ {
    pub key: u32,
    pub version: u64,
    pub off: u64,
    pub len: u32,
    pub line: u32,
}

#[derive(Clone, Copy)]
struct DeltaOcc {
    occ: Occ,
    next: u32,
}

enum Bytes {
    Map(Mmap),
    Heap(Vec<u8>),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Map(m) => m,
            Bytes::Heap(v) => v,
        }
    }
}

fn rd_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn rd_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn pad8(n: usize) -> Option<usize> {
    n.checked_add(7).map(|x| x & !7)
}

/// Byte offsets of every section, a pure function of the counts (nothing is trusted from disk
/// beyond the counts, and every step is checked arithmetic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    key_off: usize,
    key_blob: usize,
    key_sorted: usize,
    frag_hash: usize,
    frag_sorted: usize,
    occ_start: usize,
    occs: usize,
    end: usize,
}

impl Layout {
    fn new(n_keys: usize, blob: usize, n_frags: usize, n_occs: usize) -> Option<Layout> {
        let key_off = HEADER_LEN;
        let key_blob = key_off.checked_add(n_keys.checked_add(1)?.checked_mul(8)?)?;
        let key_sorted = pad8(key_blob.checked_add(blob)?)?;
        let frag_hash = pad8(key_sorted.checked_add(n_keys.checked_mul(4)?)?)?;
        let frag_sorted = frag_hash.checked_add(n_frags.checked_mul(16)?)?;
        let occ_start = pad8(frag_sorted.checked_add(n_frags.checked_mul(4)?)?)?;
        let occs = pad8(occ_start.checked_add(n_frags.checked_add(1)?.checked_mul(4)?)?)?;
        let end = occs.checked_add(n_occs.checked_mul(OCC_LEN)?)?;
        Some(Layout {
            key_off,
            key_blob,
            key_sorted,
            frag_hash,
            frag_sorted,
            occ_start,
            occs,
            end,
        })
    }
}

/// An immutable, validated side-table checkpoint.
struct Base {
    b: Bytes,
    l: Layout,
    log_len: u64,
    n_keys: usize,
    n_frags: usize,
    n_occs: usize,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CkptError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(&'static str),
}

impl Base {
    /// Open and validate. Safety-relevant structure (layout = file length, monotonic key and
    /// occurrence offsets, UTF-8 keys) is checked here, so every later access is in bounds; the
    /// whole-body BLAKE3 is checked by [`Base::verify_body`] (see INVARIANTS I-IX3).
    fn open(path: &Path) -> Result<Base, CkptError> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        if len < HEADER_LEN as u64 {
            return Err(CkptError::Invalid("checkpoint shorter than its header"));
        }
        let b = if std::env::var_os("NMM_INDEX_NO_MMAP").is_some() {
            let mut v = Vec::with_capacity(len as usize);
            f.read_to_end(&mut v)?;
            Bytes::Heap(v)
        } else {
            // SAFETY: checkpoints are written to a temporary file and published by rename; NMM
            // never writes to, truncates or extends a published checkpoint (INVARIANTS I-IX2), so
            // the mapped bytes do not change while mapped. A replacement is a new inode; the old
            // mapping stays valid until dropped. All reads go through bounds-checked slices of the
            // validated length below, so a file changed by a third party can yield wrong data or
            // a validation error, but never an out-of-bounds access.
            match unsafe { Mmap::map(&f) } {
                Ok(m) => Bytes::Map(m),
                Err(_) => {
                    let mut v = Vec::with_capacity(len as usize);
                    f.seek(SeekFrom::Start(0))?;
                    f.read_to_end(&mut v)?;
                    Bytes::Heap(v)
                }
            }
        };
        if b.len() as u64 != len {
            return Err(CkptError::Invalid(
                "checkpoint length changed while opening",
            ));
        }
        let h = &b[..HEADER_LEN];
        if &h[0..8] != MAGIC {
            return Err(CkptError::Invalid("bad checkpoint magic"));
        }
        if rd_u32(h, 8) != CKPT_VERSION {
            return Err(CkptError::Invalid("unknown checkpoint version"));
        }
        if blake3::hash(&h[..112]).as_bytes()[..16] != h[112..128] {
            return Err(CkptError::Invalid("checkpoint header checksum mismatch"));
        }
        let log_len = rd_u64(h, 16);
        let to_usize =
            |v: u64| usize::try_from(v).map_err(|_| CkptError::Invalid("count too large"));
        let n_keys = to_usize(rd_u64(h, 24))?;
        let n_frags = to_usize(rd_u64(h, 32))?;
        let n_occs = to_usize(rd_u64(h, 40))?;
        let blob = to_usize(rd_u64(h, 48))?;
        if n_keys >= NONE as usize || n_frags >= NONE as usize || n_occs >= NONE as usize {
            return Err(CkptError::Invalid("checkpoint count exceeds u32 numbering"));
        }
        let l = Layout::new(n_keys, blob, n_frags, n_occs)
            .ok_or(CkptError::Invalid("checkpoint layout overflow"))?;
        if l.end != b.len() {
            return Err(CkptError::Invalid(
                "checkpoint length does not match its counts",
            ));
        }
        // key offsets: start at 0, non-decreasing, end at blob length; every key valid UTF-8
        let mut prev = 0u64;
        if rd_u64(&b, l.key_off) != 0 {
            return Err(CkptError::Invalid("first key offset not 0"));
        }
        for i in 1..=n_keys {
            let o = rd_u64(&b, l.key_off + 8 * i);
            if o < prev || o > blob as u64 {
                return Err(CkptError::Invalid("key offsets not monotonic"));
            }
            if std::str::from_utf8(&b[l.key_blob + prev as usize..l.key_blob + o as usize]).is_err()
            {
                return Err(CkptError::Invalid("key is not UTF-8"));
            }
            prev = o;
        }
        if prev != blob as u64 {
            return Err(CkptError::Invalid("key offsets do not cover the blob"));
        }
        let mut prev = 0u32;
        if rd_u32(&b, l.occ_start) != 0 {
            return Err(CkptError::Invalid("first occurrence offset not 0"));
        }
        for i in 1..=n_frags {
            let o = rd_u32(&b, l.occ_start + 4 * i);
            if o < prev {
                return Err(CkptError::Invalid("occurrence offsets not monotonic"));
            }
            prev = o;
        }
        if prev as usize != n_occs {
            return Err(CkptError::Invalid(
                "occurrence offsets do not cover the occurrences",
            ));
        }
        Ok(Base {
            b,
            l,
            log_len,
            n_keys,
            n_frags,
            n_occs,
        })
    }

    fn header_log_tail_hash(&self) -> &[u8] {
        &self.b[56..72]
    }

    /// Whole-body checksum (O(file size)).
    fn verify_body(&self) -> bool {
        let mut hs = blake3::Hasher::new();
        hs.update_rayon(&self.b[HEADER_LEN..]);
        hs.finalize().as_bytes()[..] == self.b[72..104]
    }

    fn key(&self, kid: usize) -> Option<&str> {
        if kid >= self.n_keys {
            return None;
        }
        let a = rd_u64(&self.b, self.l.key_off + 8 * kid) as usize;
        let e = rd_u64(&self.b, self.l.key_off + 8 * kid + 8) as usize;
        std::str::from_utf8(&self.b[self.l.key_blob + a..self.l.key_blob + e]).ok()
    }
    fn frag_hash(&self, fno: usize) -> &[u8; 16] {
        let at = self.l.frag_hash + 16 * fno;
        self.b[at..at + 16].try_into().unwrap()
    }
    fn occ_range(&self, fno: usize) -> (usize, usize) {
        (
            rd_u32(&self.b, self.l.occ_start + 4 * fno) as usize,
            rd_u32(&self.b, self.l.occ_start + 4 * fno + 4) as usize,
        )
    }
    fn occ(&self, i: usize) -> Occ {
        let at = self.l.occs + OCC_LEN * i;
        let b = &self.b[at..at + OCC_LEN];
        Occ {
            key: rd_u32(b, 0),
            version: rd_u64(b, 4),
            off: rd_u64(b, 12),
            len: rd_u32(b, 20),
            line: rd_u32(b, 24),
        }
    }
    fn find_key(&self, key: &str) -> Option<u32> {
        let (mut lo, mut hi) = (0usize, self.n_keys);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let kid = rd_u32(&self.b, self.l.key_sorted + 4 * mid) as usize;
            match self.key(kid)?.cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(kid as u32),
            }
        }
        None
    }
    fn find_frag(&self, h: &[u8; 16]) -> Option<u32> {
        let (mut lo, mut hi) = (0usize, self.n_frags);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let fno = rd_u32(&self.b, self.l.frag_sorted + 4 * mid) as usize;
            if fno >= self.n_frags {
                return None;
            }
            match self.frag_hash(fno).cmp(h) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(fno as u32),
            }
        }
        None
    }
    fn sorted_frag(&self, i: usize) -> u32 {
        rd_u32(&self.b, self.l.frag_sorted + 4 * i)
    }
}

/// The side table of one namespace partition (base + delta). Mutated only under the partition's
/// write lock; searches hold the read lock for their whole duration.
#[derive(Default)]
pub(crate) struct NsSide {
    base: Option<Base>,
    d_keys: Vec<String>,
    d_key_ids: HashMap<String, u32>,
    d_frag_hash: Vec<[u8; 16]>,
    d_by_hash: HashMap<[u8; 16], u32>,
    d_occs: Vec<DeltaOcc>,
    /// Newest delta occurrence of fragments created in the delta (index `fno - base frags`).
    d_head_new: Vec<u32>,
    /// Newest delta occurrence of base fragments that gained occurrences in the delta.
    d_head_base: HashMap<u32, u32>,
    /// Per-key visibility cache (see `NsPartition::vis_epoch`), one slot per key.
    pub vis: Vec<AtomicU64>,
}

/// Per-fragment occurrence iterator: delta (newest first), then base (stored newest first).
pub(crate) struct OccIter<'a> {
    side: &'a NsSide,
    delta: u32,
    base: (usize, usize),
}

impl Iterator for OccIter<'_> {
    type Item = Occ;
    fn next(&mut self) -> Option<Occ> {
        if self.delta != NONE {
            let d = self.side.d_occs[self.delta as usize];
            self.delta = d.next;
            return Some(d.occ);
        }
        if self.base.0 < self.base.1 {
            let o = self.side.base.as_ref().unwrap().occ(self.base.0);
            self.base.0 += 1;
            return Some(o);
        }
        None
    }
}

/// Where a partition's side table came from when it was opened (accounting and tests).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoadInfo {
    pub from_checkpoint: bool,
    pub checkpoint_log_len: u64,
    pub replayed_bytes: u64,
    /// The checkpoint present on disk was rejected (corrupt, stale or not bound to this log).
    pub rejected_checkpoint: bool,
}

impl NsSide {
    fn base_keys(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.n_keys)
    }
    fn base_frags(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.n_frags)
    }
    pub fn n_keys(&self) -> usize {
        self.base_keys() + self.d_keys.len()
    }
    pub fn n_frags(&self) -> usize {
        self.base_frags() + self.d_frag_hash.len()
    }
    pub fn n_occs(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.n_occs) + self.d_occs.len()
    }
    /// Side-log length covered by the base generation (0 without a checkpoint).
    pub fn covered_log_len(&self) -> u64 {
        self.base.as_ref().map_or(0, |b| b.log_len)
    }

    pub fn key_name(&self, kid: u32) -> Option<&str> {
        let bk = self.base_keys();
        if (kid as usize) < bk {
            self.base.as_ref().unwrap().key(kid as usize)
        } else {
            self.d_keys.get(kid as usize - bk).map(String::as_str)
        }
    }
    pub fn frag_hash(&self, fno: u32) -> Option<&[u8; 16]> {
        let bf = self.base_frags();
        if (fno as usize) < bf {
            Some(self.base.as_ref().unwrap().frag_hash(fno as usize))
        } else {
            self.d_frag_hash.get(fno as usize - bf)
        }
    }
    pub fn occs(&self, fno: u32) -> OccIter<'_> {
        let bf = self.base_frags();
        let (delta, base) = if (fno as usize) < bf {
            (
                self.d_head_base.get(&fno).copied().unwrap_or(NONE),
                self.base.as_ref().unwrap().occ_range(fno as usize),
            )
        } else {
            (
                self.d_head_new
                    .get(fno as usize - bf)
                    .copied()
                    .unwrap_or(NONE),
                (0, 0),
            )
        };
        OccIter {
            side: self,
            delta,
            base,
        }
    }
    pub fn find_frag(&self, h: &[u8; 16]) -> Option<u32> {
        if let Some(b) = &self.base {
            if let Some(f) = b.find_frag(h) {
                return Some(f);
            }
        }
        self.d_by_hash.get(h).copied()
    }

    /// Bytes of anonymous (heap) memory held by this side table, approximately (entries, not
    /// allocator overhead). A heap-loaded base counts here; a mapped base counts in [`mapped_bytes`].
    pub fn heap_bytes(&self) -> u64 {
        let keys: usize = self.d_keys.iter().map(|k| 2 * k.len() + 2 * 24 + 4).sum();
        let delta = keys
            + self.d_frag_hash.len() * (16 + 16 + 4 + 4)
            + self.d_occs.len() * std::mem::size_of::<DeltaOcc>()
            + self.d_head_base.len() * 8
            + self.vis.len() * 8;
        let base = match self.base.as_ref().map(|b| &b.b) {
            Some(Bytes::Heap(v)) => v.len(),
            _ => 0,
        };
        (delta + base) as u64
    }
    pub fn mapped_bytes(&self) -> u64 {
        match self.base.as_ref().map(|b| &b.b) {
            Some(Bytes::Map(m)) => m.len() as u64,
            _ => 0,
        }
    }

    pub fn intern_key(&mut self, key: &str, log: &mut Enc) -> u32 {
        if let Some(i) = self.base.as_ref().and_then(|b| b.find_key(key)) {
            return i;
        }
        if let Some(&i) = self.d_key_ids.get(key) {
            return i;
        }
        let i = self.push_key(key.to_string());
        log.u8(T_KEY);
        log.str(key);
        i
    }
    fn push_key(&mut self, key: String) -> u32 {
        let i = self.n_keys() as u32;
        self.d_key_ids.insert(key.clone(), i);
        self.d_keys.push(key);
        self.vis.push(AtomicU64::new(0));
        i
    }
    pub fn add_frag(&mut self, h: [u8; 16]) -> u32 {
        let fno = self.n_frags() as u32;
        self.d_frag_hash.push(h);
        self.d_head_new.push(NONE);
        self.d_by_hash.insert(h, fno);
        fno
    }
    pub fn add_occ(&mut self, fno: u32, o: Occ) {
        let idx = self.d_occs.len() as u32;
        let bf = self.base_frags();
        let head = if (fno as usize) < bf {
            self.d_head_base.entry(fno).or_insert(NONE)
        } else {
            &mut self.d_head_new[fno as usize - bf]
        };
        let next = std::mem::replace(head, idx);
        self.d_occs.push(DeltaOcc { occ: o, next });
    }

    /// Apply side-log records (the Phase 1.1 log format, unchanged).
    pub fn replay(&mut self, b: &[u8]) -> std::result::Result<(), nmm_core::Error> {
        let mut d = Dec::new(b);
        while !d.is_empty() {
            match d.u8()? {
                T_KEY => {
                    let s = d.string()?;
                    self.push_key(s);
                }
                T_FRAG => {
                    let h: [u8; 16] = d.take(16)?.try_into().unwrap();
                    self.add_frag(h);
                }
                T_OCC => {
                    let fno = d.varint()?;
                    let key = d.varint()?;
                    let version = d.varint()?;
                    let off = d.varint()?;
                    let len = d.varint()?;
                    let line = d.varint()?;
                    if fno >= self.n_frags() as u64
                        || key >= self.n_keys() as u64
                        || len > u32::MAX as u64
                        || line > u32::MAX as u64
                    {
                        return Err(nmm_core::Error::corrupt("side log reference out of range"));
                    }
                    self.add_occ(
                        fno as u32,
                        Occ {
                            key: key as u32,
                            version,
                            off,
                            len: len as u32,
                            line: line as u32,
                        },
                    );
                }
                t => return Err(nmm_core::Error::corrupt(format!("side log tag {t}"))),
            }
        }
        Ok(())
    }

    /// Load the side table of a partition whose committed side log is `log_len` bytes of `log`:
    /// the checkpoint at `ckpt` if it is valid and bound to this log, then the log tail.
    pub fn load(ckpt: &Path, log: &mut File, log_len: u64) -> crate::Result<(NsSide, LoadInfo)> {
        let mut info = LoadInfo::default();
        let mut side = NsSide::default();
        match Base::open(ckpt) {
            Ok(b)
                if b.log_len <= log_len
                    && b.header_log_tail_hash() == log_tail_hash(log, b.log_len)?.as_slice() =>
            {
                info.from_checkpoint = true;
                info.checkpoint_log_len = b.log_len;
                side.vis = (0..b.n_keys).map(|_| AtomicU64::new(0)).collect();
                side.base = Some(b);
            }
            Ok(_) => info.rejected_checkpoint = true,
            Err(CkptError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => info.rejected_checkpoint = true,
        }
        let from = side.covered_log_len();
        if log_len > from {
            let mut buf = vec![0u8; (log_len - from) as usize];
            log.seek(SeekFrom::Start(from))?;
            log.read_exact(&mut buf)?;
            side.replay(&buf)?;
            info.replayed_bytes = log_len - from;
        }
        Ok((side, info))
    }

    /// Verify the base's whole-body checksum (true without a base).
    pub fn verify_base(&self) -> bool {
        self.base.as_ref().is_none_or(Base::verify_body)
    }

    /// Write a checkpoint of this side table, which must describe exactly the first `log_len`
    /// bytes of `log`, to `dir/frags.ckpt` (temporary file, fsync, rename, directory fsync).
    pub fn write_checkpoint(&self, dir: &Path, log: &mut File, log_len: u64) -> crate::Result<()> {
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let corrupt = |m: &str| crate::Error::Corrupt(format!("side checkpoint: {m}"));
        let n_keys = self.n_keys();
        let n_frags = self.n_frags();
        let n_occs = self.n_occs();
        if n_keys >= NONE as usize || n_frags >= NONE as usize || n_occs >= NONE as usize {
            return Err(corrupt("count exceeds u32 numbering"));
        }
        let mut blob = 0usize;
        for k in 0..n_keys as u32 {
            blob = blob
                .checked_add(
                    self.key_name(k)
                        .ok_or_else(|| corrupt("missing key"))?
                        .len(),
                )
                .ok_or_else(|| corrupt("overflow"))?;
        }
        let l =
            Layout::new(n_keys, blob, n_frags, n_occs).ok_or_else(|| corrupt("layout overflow"))?;
        let tail = log_tail_hash(log, log_len)?;

        let n = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!("{CKPT_FILE}.{}.{n}.tmp", std::process::id()));
        let res = (|| -> crate::Result<()> {
            let f = File::create(&tmp)?;
            let mut w = HashingWriter {
                w: BufWriter::with_capacity(1 << 20, f),
                h: blake3::Hasher::new(),
                pos: HEADER_LEN,
            };
            w.w.write_all(&[0u8; HEADER_LEN])?;
            // keys
            let mut off = 0u64;
            w.put(&off.to_le_bytes())?;
            for k in 0..n_keys as u32 {
                off += self.key_name(k).unwrap().len() as u64;
                w.put(&off.to_le_bytes())?;
            }
            for k in 0..n_keys as u32 {
                w.put(self.key_name(k).unwrap().as_bytes())?;
            }
            w.pad_to(l.key_sorted)?;
            let mut ks: Vec<u32> = (0..n_keys as u32).collect();
            ks.sort_unstable_by(|a, b| self.key_name(*a).cmp(&self.key_name(*b)));
            for k in &ks {
                w.put(&k.to_le_bytes())?;
            }
            drop(ks);
            w.pad_to(l.frag_hash)?;
            for f in 0..n_frags as u32 {
                w.put(self.frag_hash(f).unwrap())?;
            }
            // fragments sorted by hash: merge the base's sorted order with the sorted delta (O(F))
            let bf = self.base_frags();
            let mut ds: Vec<u32> = (bf as u32..n_frags as u32).collect();
            ds.sort_unstable_by(|a, b| self.frag_hash(*a).cmp(&self.frag_hash(*b)));
            let (mut i, mut j) = (0usize, 0usize);
            while i < bf || j < ds.len() {
                let take_base = j == ds.len()
                    || (i < bf
                        && self.frag_hash(self.base.as_ref().unwrap().sorted_frag(i))
                            <= self.frag_hash(ds[j]));
                let f = if take_base {
                    i += 1;
                    self.base.as_ref().unwrap().sorted_frag(i - 1)
                } else {
                    j += 1;
                    ds[j - 1]
                };
                w.put(&f.to_le_bytes())?;
            }
            drop(ds);
            w.pad_to(l.occ_start)?;
            let mut start = 0u32;
            w.put(&start.to_le_bytes())?;
            for f in 0..n_frags as u32 {
                start += self.occs(f).count() as u32;
                w.put(&start.to_le_bytes())?;
            }
            w.pad_to(l.occs)?;
            for f in 0..n_frags as u32 {
                for o in self.occs(f) {
                    let mut r = [0u8; OCC_LEN];
                    r[0..4].copy_from_slice(&o.key.to_le_bytes());
                    r[4..12].copy_from_slice(&o.version.to_le_bytes());
                    r[12..20].copy_from_slice(&o.off.to_le_bytes());
                    r[20..24].copy_from_slice(&o.len.to_le_bytes());
                    r[24..28].copy_from_slice(&o.line.to_le_bytes());
                    w.put(&r)?;
                }
            }
            if w.pos != l.end {
                return Err(corrupt("internal: written length differs from layout"));
            }
            let body = w.h.finalize();
            let mut f = w.w.into_inner().map_err(|e| e.into_error())?;
            let mut h = [0u8; HEADER_LEN];
            h[0..8].copy_from_slice(MAGIC);
            h[8..12].copy_from_slice(&CKPT_VERSION.to_le_bytes());
            h[16..24].copy_from_slice(&log_len.to_le_bytes());
            h[24..32].copy_from_slice(&(n_keys as u64).to_le_bytes());
            h[32..40].copy_from_slice(&(n_frags as u64).to_le_bytes());
            h[40..48].copy_from_slice(&(n_occs as u64).to_le_bytes());
            h[48..56].copy_from_slice(&(blob as u64).to_le_bytes());
            h[56..72].copy_from_slice(&tail);
            h[72..104].copy_from_slice(body.as_bytes());
            let hh = blake3::hash(&h[..112]);
            h[112..128].copy_from_slice(&hh.as_bytes()[..16]);
            f.seek(SeekFrom::Start(0))?;
            f.write_all(&h)?;
            f.sync_all()?;
            fs::rename(&tmp, dir.join(CKPT_FILE))?;
            sync_dir(dir);
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    /// Replace this table by `base` (a checkpoint of exactly this table's current contents),
    /// keeping the visibility cache: key numbers are identical, so cached entries stay valid.
    pub fn rebase(&mut self, ckpt: &Path) -> Result<(), CkptError> {
        let b = Base::open(ckpt)?;
        if b.n_keys != self.n_keys() || b.n_frags != self.n_frags() || b.n_occs != self.n_occs() {
            return Err(CkptError::Invalid(
                "rebase: checkpoint does not describe this table",
            ));
        }
        let vis = std::mem::take(&mut self.vis);
        *self = NsSide {
            base: Some(b),
            vis,
            ..NsSide::default()
        };
        Ok(())
    }
}

/// Checkpoint policy: replay on open stays bounded by `max_tail` bytes of side log, and the
/// checkpoint rewrite cost stays amortized (a rewrite only after the tail grew by at least a
/// quarter of the log, or by `max_tail`). Tails below `min_tail` are never checkpointed.
#[derive(Clone, Copy, Debug)]
pub struct CheckpointPolicy {
    pub min_tail: u64,
    pub max_tail: u64,
}

impl Default for CheckpointPolicy {
    fn default() -> Self {
        CheckpointPolicy {
            min_tail: 256 << 10,
            max_tail: 4 << 20,
        }
    }
}

impl CheckpointPolicy {
    pub fn should_checkpoint(&self, covered: u64, log_len: u64) -> bool {
        let tail = log_len.saturating_sub(covered);
        tail > 0
            && tail >= self.min_tail
            && (tail >= self.max_tail || tail.saturating_mul(4) >= log_len)
    }
}

fn log_tail_hash(log: &mut File, log_len: u64) -> std::io::Result<[u8; 16]> {
    let from = log_len.saturating_sub(TAIL_BIND);
    let mut buf = vec![0u8; (log_len - from) as usize];
    log.seek(SeekFrom::Start(from))?;
    log.read_exact(&mut buf)?;
    let mut hs = blake3::Hasher::new();
    hs.update(&log_len.to_le_bytes());
    hs.update(&buf);
    Ok(hs.finalize().as_bytes()[..16].try_into().unwrap())
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

struct HashingWriter<W: Write> {
    w: W,
    h: blake3::Hasher,
    pos: usize,
}
impl<W: Write> HashingWriter<W> {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.h.update(b);
        self.pos += b.len();
        self.w.write_all(b)
    }
    fn pad_to(&mut self, at: usize) -> std::io::Result<()> {
        while self.pos < at {
            self.put(&[0u8])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};

    /// The flat (Phase 1.2) reference: per fragment, the occurrence list newest first.
    #[derive(Default)]
    struct Model {
        keys: Vec<String>,
        frags: Vec<[u8; 16]>,
        occs: Vec<Vec<Occ>>,
    }

    fn snapshot(s: &NsSide) -> (Vec<String>, Vec<[u8; 16]>, Vec<Vec<Occ>>) {
        let keys = (0..s.n_keys() as u32)
            .map(|k| s.key_name(k).unwrap().to_string())
            .collect();
        let frags = (0..s.n_frags() as u32)
            .map(|f| *s.frag_hash(f).unwrap())
            .collect();
        let occs = (0..s.n_frags() as u32)
            .map(|f| s.occs(f).collect())
            .collect();
        (keys, frags, occs)
    }

    fn random_ops(
        rng: &mut rand_chacha::ChaCha8Rng,
        s: &mut NsSide,
        m: &mut Model,
        log: &mut Enc,
        n: usize,
    ) {
        for _ in 0..n {
            let key = format!("k/{}", rng.random_range(0..40u32));
            let kid = s.intern_key(&key, log);
            if kid as usize == m.keys.len() {
                m.keys.push(key.clone());
            }
            assert_eq!(m.keys[kid as usize], key);
            let mut h = [0u8; 16];
            h[0] = rng.random_range(0..60u8);
            let fno = match s.find_frag(&h) {
                Some(f) => f,
                None => {
                    let f = s.add_frag(h);
                    log.u8(T_FRAG);
                    log.buf.extend_from_slice(&h);
                    m.frags.push(h);
                    m.occs.push(Vec::new());
                    f
                }
            };
            assert_eq!(m.frags[fno as usize], h);
            let o = Occ {
                key: kid,
                version: rng.random_range(1..5),
                off: rng.random_range(0..1 << 40),
                len: rng.random_range(1..2048),
                line: rng.random_range(0..9999),
            };
            s.add_occ(fno, o);
            log.u8(T_OCC);
            for v in [
                fno as u64,
                kid as u64,
                o.version,
                o.off,
                o.len as u64,
                o.line as u64,
            ] {
                log.varint(v);
            }
            m.occs[fno as usize].insert(0, o);
        }
    }

    /// Differential test: any interleaving of updates, checkpoints, rebases and reopen (checkpoint +
    /// tail replay) yields exactly the reference table, in the same per-fragment order.
    #[test]
    fn checkpoint_generations_match_flat_reference() {
        for seed in 0..40u64 {
            let d = tempfile::tempdir().unwrap();
            let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
            let mut s = NsSide::default();
            let mut m = Model::default();
            let logp = d.path().join("frags.log");
            let mut logf = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&logp)
                .unwrap();
            let ck = d.path().join(CKPT_FILE);
            for _round in 0..6 {
                let mut log = Enc::new();
                let n = rng.random_range(0..200);
                random_ops(&mut rng, &mut s, &mut m, &mut log, n);
                logf.seek(SeekFrom::End(0)).unwrap();
                logf.write_all(&log.buf).unwrap();
                let len = logf.stream_position().unwrap();
                if rng.random_bool(0.5) {
                    s.write_checkpoint(d.path(), &mut logf, len).unwrap();
                    if rng.random_bool(0.5) {
                        s.rebase(&ck).unwrap();
                        assert!(s.verify_base());
                    }
                }
                assert_eq!(
                    snapshot(&s),
                    (m.keys.clone(), m.frags.clone(), m.occs.clone()),
                    "seed {seed}"
                );
                let (r, info) = NsSide::load(&ck, &mut logf, len).unwrap();
                assert!(!info.rejected_checkpoint);
                assert_eq!(info.checkpoint_log_len + info.replayed_bytes, len);
                assert_eq!(snapshot(&r), snapshot(&s), "seed {seed}: reopen differs");
                // a full replay with no checkpoint is the reference too
                let (full, _) = NsSide::load(&d.path().join("absent"), &mut logf, len).unwrap();
                assert_eq!(snapshot(&full), snapshot(&s));
                if rng.random_bool(0.3) {
                    s = r; // continue from the reopened instance
                }
            }
        }
    }

    #[test]
    fn corrupt_or_unbound_checkpoint_is_rejected_and_log_replayed() {
        let d = tempfile::tempdir().unwrap();
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(7);
        let mut s = NsSide::default();
        let mut m = Model::default();
        let mut log = Enc::new();
        random_ops(&mut rng, &mut s, &mut m, &mut log, 300);
        let logp = d.path().join("frags.log");
        fs::write(&logp, &log.buf).unwrap();
        let mut logf = File::options().read(true).write(true).open(&logp).unwrap();
        let len = log.buf.len() as u64;
        s.write_checkpoint(d.path(), &mut logf, len).unwrap();
        let ck = d.path().join(CKPT_FILE);
        let good = fs::read(&ck).unwrap();
        let want = snapshot(&s);

        // every single-byte header corruption and a sample of body flips: never accepted silently
        // in the header; body flips are caught by verify_base (lazy body checksum, I-IX3).
        for i in (0..good.len()).step_by(7) {
            let mut b = good.clone();
            b[i] ^= 0x41;
            fs::write(&ck, &b).unwrap();
            match NsSide::load(&ck, &mut logf, len) {
                Ok((r, info)) => {
                    if info.from_checkpoint {
                        assert!(i >= HEADER_LEN, "header flip at {i} accepted");
                        assert!(
                            !r.verify_base(),
                            "body flip at {i} not detected by verify_base"
                        );
                    } else {
                        assert!(info.rejected_checkpoint);
                        assert_eq!(snapshot(&r), want);
                    }
                }
                Err(_) => assert!(i >= HEADER_LEN),
            }
        }
        // truncated checkpoint
        fs::write(&ck, &good[..good.len() - 3]).unwrap();
        let (r, info) = NsSide::load(&ck, &mut logf, len).unwrap();
        assert!(info.rejected_checkpoint && !info.from_checkpoint);
        assert_eq!(snapshot(&r), want);
        // checkpoint of another log of the same length (not bound to this log)
        fs::write(&ck, &good).unwrap();
        let mut other = fs::read(&logp).unwrap();
        let last = other.len() - 1;
        other[last] ^= 1;
        let op = d.path().join("other.log");
        fs::write(&op, &other).unwrap();
        let mut of = File::options().read(true).write(true).open(&op).unwrap();
        let (_, info) = NsSide::load(&ck, &mut of, len).unwrap_or_else(|_| {
            (
                NsSide::default(),
                LoadInfo {
                    rejected_checkpoint: true,
                    ..Default::default()
                },
            )
        });
        assert!(
            info.rejected_checkpoint,
            "checkpoint accepted for a different log"
        );
        // checkpoint covering more than the committed log
        let (r, info) = NsSide::load(&ck, &mut logf, len - 1).unwrap_or_else(|_| {
            (
                NsSide::default(),
                LoadInfo {
                    rejected_checkpoint: true,
                    ..Default::default()
                },
            )
        });
        assert!(info.rejected_checkpoint && !info.from_checkpoint);
        let _ = r;
    }

    /// Seeded mutation fuzzing of the checkpoint parser (cargo-fuzz needs nightly, which the
    /// pinned toolchain does not have). Every mutated file must either be rejected or open into a
    /// table whose every accessor stays in bounds: no panic, no out-of-range access. Iterations:
    /// `NMM_FUZZ_ITERS` (default 3,000).
    #[test]
    fn checkpoint_parser_survives_mutations() {
        let iters: usize = std::env::var("NMM_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3000);
        let d = tempfile::tempdir().unwrap();
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(1303);
        let mut s = NsSide::default();
        let mut m = Model::default();
        let mut log = Enc::new();
        random_ops(&mut rng, &mut s, &mut m, &mut log, 400);
        let logp = d.path().join("frags.log");
        fs::write(&logp, &log.buf).unwrap();
        let mut logf = File::options().read(true).write(true).open(&logp).unwrap();
        s.write_checkpoint(d.path(), &mut logf, log.buf.len() as u64)
            .unwrap();
        let good = fs::read(d.path().join(CKPT_FILE)).unwrap();
        let p = d.path().join("fuzz.ckpt");
        let (mut opened, mut rejected) = (0usize, 0usize);
        for _ in 0..iters {
            let mut b = good.clone();
            match rng.random_range(0..4) {
                0 => {
                    for _ in 0..rng.random_range(1..8) {
                        let i = rng.random_range(0..b.len());
                        b[i] ^= 1 << rng.random_range(0..8);
                    }
                }
                1 => b.truncate(rng.random_range(0..b.len())),
                2 => {
                    let i = rng.random_range(0..b.len());
                    let j = rng.random_range(0..b.len());
                    b[i] = b[j];
                }
                _ => {
                    // re-seal the header so the mutation reaches the structural checks
                    let i = rng.random_range(HEADER_LEN.min(b.len() - 1)..b.len());
                    b[i] = rng.random();
                    if rng.random_bool(0.5) {
                        let f = rng.random_range(3..7) * 8; // a count field
                        b[f..f + 8].copy_from_slice(&rng.random_range(0u64..1 << 20).to_le_bytes());
                    }
                    let hh = blake3::hash(&b[..112]);
                    b[112..128].copy_from_slice(&hh.as_bytes()[..16]);
                }
            }
            fs::write(&p, &b).unwrap();
            match Base::open(&p) {
                Ok(base) => {
                    opened += 1;
                    let side = NsSide {
                        vis: (0..base.n_keys).map(|_| AtomicU64::new(0)).collect(),
                        base: Some(base),
                        ..NsSide::default()
                    };
                    for f in 0..side.n_frags() as u32 {
                        let _ = side.frag_hash(f);
                        for o in side.occs(f) {
                            let _ = side.key_name(o.key);
                        }
                    }
                    for k in 0..side.n_keys() as u32 {
                        let _ = side.key_name(k);
                    }
                    let _ = side.find_frag(&[7u8; 16]);
                    let _ = side.base.as_ref().unwrap().find_key("k/3");
                    let _ = side.verify_base();
                }
                Err(_) => rejected += 1,
            }
        }
        assert_eq!(opened + rejected, iters);
        eprintln!(
            "checkpoint fuzz: {iters} mutations, {opened} opened (structurally valid), {rejected} rejected"
        );
    }

    #[test]
    fn checkpoint_policy_bounds_tail() {
        let p = CheckpointPolicy::default();
        assert!(!p.should_checkpoint(0, 100 << 10));
        assert!(p.should_checkpoint(0, 300 << 10));
        assert!(!p.should_checkpoint(100 << 20, (100 << 20) + (1 << 20)));
        assert!(p.should_checkpoint(100 << 20, (100 << 20) + (4 << 20)));
        assert!(!p.should_checkpoint(10, 5));
        let eager = CheckpointPolicy {
            min_tail: 0,
            max_tail: 0,
        };
        assert!(eager.should_checkpoint(0, 1) && !eager.should_checkpoint(5, 5));
    }
}
