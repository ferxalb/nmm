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
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

pub(crate) const T_KEY: u8 = 2;
pub(crate) const T_FRAG: u8 = 3;
pub(crate) const T_OCC: u8 = 4;

/// Phase 1.3 checkpoint name (one file, replaced by rename). Phase 1.4 still reads it (backward
/// compatibility) but publishes generations under unique names, see [`gen_name`].
pub(crate) const CKPT_FILE: &str = "frags.ckpt";
/// At most this many checkpoint files are validated per open (newest first), so a directory
/// with many corrupt generations cannot multiply open cost (INVARIANTS I-IX5).
pub(crate) const MAX_CANDIDATES: usize = 3;
/// Side-log replay reads the log in pieces of at most this many bytes (bounded transient
/// memory, independent of log size; RESOURCE_MODEL.md).
pub(crate) const REPLAY_CHUNK: usize = 4 << 20;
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
        let b = if cfg!(miri) || std::env::var_os("NMM_INDEX_NO_MMAP").is_some() {
            let mut v = Vec::with_capacity(len as usize);
            f.read_to_end(&mut v)?;
            Bytes::Heap(v)
        } else {
            // SAFETY (memmap2 contract: UB if the file is modified, in or out of process, while
            // mapped). Preconditions and how each is enforced (docs/CONCURRENCY.md U1):
            // 1. NMM never writes, truncates or extends a published checkpoint: generations are
            //    written under a temporary name, fsynced, made read-only and renamed to a name
            //    that no other generation uses (I-IX2). NMM never renames over a generation.
            // 2. Generations are deleted only by the index writer (WRITER.lock holder). Deletion
            //    unlinks the name; on Unix the mapped inode lives until the last mapping drops.
            //    On Windows deletion of a mapped file fails and is retried later.
            // 3. Every access is a bounds-checked slice of the length validated below.
            // NOT enforced: a third party (another program, or a user with write permission
            // despite the read-only mode bits) truncating or rewriting the file in place. That
            // can raise SIGBUS or change bytes under the reader. It is outside the guarantee,
            // and `NMM_INDEX_NO_MMAP=1` (heap copy) is the mitigation for untrusted directories.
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
        Base::parse(b)
    }

    /// Validate checkpoint bytes from a heap buffer. The fuzz targets and the Miri tests use
    /// this; it runs the same checks as a mapped open.
    #[cfg_attr(not(any(test, fuzzing)), allow(dead_code))]
    pub(crate) fn parse_heap(v: Vec<u8>) -> Result<Base, CkptError> {
        if v.len() < HEADER_LEN {
            return Err(CkptError::Invalid("checkpoint shorter than its header"));
        }
        Base::parse(Bytes::Heap(v))
    }

    fn parse(b: Bytes) -> Result<Base, CkptError> {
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
        // Phase 1.5 (R-12): one thread everywhere. Phase 1.4 hashed with `update_rayon` natively
        // and with `update` under `cfg(miri)` only, so Miri checked a path production did not
        // run. Only `Index::verify_checkpoints` (explicit verification, off the request path)
        // calls this, so the single-thread cost is acceptable; the digest is the same.
        hs.update(&self.b[HEADER_LEN..]);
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LoadInfo {
    pub from_checkpoint: bool,
    pub checkpoint_log_len: u64,
    pub replayed_bytes: u64,
    /// A checkpoint present on disk was rejected (corrupt, stale or not bound to this log).
    pub rejected_checkpoint: bool,
    /// The generation that was loaded.
    pub generation: Option<PathBuf>,
    /// Files that were tried and rejected (the writer deletes them: I-IX5).
    pub rejected: Vec<PathBuf>,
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
    /// Number of occurrences for `fno`, counting the checkpoint base range in O(1) without
    /// scanning the mapped occurrence table.
    pub fn occ_count(&self, fno: u32) -> usize {
        let bf = self.base_frags();
        let (mut cur, base_len) = if (fno as usize) < bf {
            let (lo, hi) = self.base.as_ref().unwrap().occ_range(fno as usize);
            (self.d_head_base.get(&fno).copied().unwrap_or(NONE), hi - lo)
        } else {
            (
                self.d_head_new
                    .get(fno as usize - bf)
                    .copied()
                    .unwrap_or(NONE),
                0,
            )
        };
        let mut n = base_len;
        while cur != NONE {
            n += 1;
            cur = self.d_occs[cur as usize].next;
        }
        n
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
        // Capacity-based (Phase 1.4): what is allocated, not what is used. A hash table with
        // capacity c holds about c * 8/7 buckets of (key, value) plus one control byte each.
        fn map<K, V>(m: &HashMap<K, V>) -> usize {
            let buckets = m.capacity() * 8 / 7 + 16;
            buckets * (std::mem::size_of::<(K, V)>() + 1)
        }
        let key_heap: usize = self.d_keys.iter().map(|k| 2 * k.capacity()).sum();
        let delta = key_heap
            + self.d_keys.capacity() * std::mem::size_of::<String>()
            + map(&self.d_key_ids)
            + self.d_frag_hash.capacity() * 16
            + map(&self.d_by_hash)
            + self.d_occs.capacity() * std::mem::size_of::<DeltaOcc>()
            + self.d_head_new.capacity() * 4
            + map(&self.d_head_base)
            + self.vis.capacity() * 8;
        let base = match self.base.as_ref().map(|b| &b.b) {
            Some(Bytes::Heap(v)) => v.capacity(),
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

    /// Apply side-log records (the Phase 1.1 log format, unchanged). All of `b` must be complete
    /// records.
    #[cfg_attr(not(any(test, fuzzing)), allow(dead_code))]
    pub fn replay(&mut self, b: &[u8]) -> std::result::Result<(), nmm_core::Error> {
        let used = self.replay_prefix(b, true)?;
        debug_assert_eq!(used, b.len());
        Ok(())
    }

    /// Apply the complete records at the start of `b` and return how many bytes they used.
    /// When `last` is false, a record cut off by the end of `b` is left for the next call.
    /// When `last` is true, an incomplete record is corruption. Each record is applied only
    /// after it has been fully decoded, so a partial record never changes the table.
    pub fn replay_prefix(
        &mut self,
        b: &[u8],
        last: bool,
    ) -> std::result::Result<usize, nmm_core::Error> {
        let mut d = Dec::new(b);
        loop {
            let at = b.len() - d.remaining();
            if d.is_empty() {
                return Ok(at);
            }
            match self.replay_one(&mut d) {
                Ok(()) => {}
                Err(e) if !last && is_truncation(&e) => return Ok(at),
                Err(e) => return Err(e),
            }
        }
    }

    fn replay_one(&mut self, d: &mut Dec<'_>) -> std::result::Result<(), nmm_core::Error> {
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
        Ok(())
    }

    /// Replay `log[from..to]` in pieces of at most [`REPLAY_CHUNK`] bytes plus one carried
    /// partial record. A record longer than 64 KiB cannot occur, because keys are at most 1 KiB,
    /// so any longer carry is reported as corruption. This also bounds memory on corrupt input.
    fn replay_stream(&mut self, log: &mut File, from: u64, to: u64) -> crate::Result<()> {
        const MAX_RECORD: usize = 64 << 10;
        log.seek(SeekFrom::Start(from))?;
        let mut buf: Vec<u8> =
            Vec::with_capacity(REPLAY_CHUNK.min((to - from) as usize) + MAX_RECORD);
        let mut pos = from;
        while pos < to {
            let n = (REPLAY_CHUNK as u64).min(to - pos) as usize;
            let start = buf.len();
            buf.resize(start + n, 0);
            log.read_exact(&mut buf[start..])?;
            pos += n as u64;
            let last = pos == to;
            let used = self.replay_prefix(&buf, last)?;
            buf.drain(..used);
            if buf.len() > MAX_RECORD {
                return Err(crate::Error::Corrupt(
                    "side log record exceeds the maximum record size".into(),
                ));
            }
        }
        if !buf.is_empty() {
            return Err(crate::Error::Corrupt(
                "side log ends inside a record".into(),
            ));
        }
        Ok(())
    }

    /// Load the side table of a partition whose committed side log is the first `log_len` bytes
    /// of `log`. It uses the newest checkpoint generation in `dir` that validates and is bound to
    /// this log, trying at most [`MAX_CANDIDATES`] files, and then replays the log tail.
    /// It never modifies `dir`. Cleanup of rejected or superseded files is
    /// [`gc_generations`], which only the index writer calls.
    pub fn load(dir: &Path, log: &mut File, log_len: u64) -> crate::Result<(NsSide, LoadInfo)> {
        let mut info = LoadInfo::default();
        let mut side = NsSide::default();
        for (named_len, path) in candidates(dir, log_len).into_iter().take(MAX_CANDIDATES) {
            match Base::open(&path) {
                Ok(b)
                    if named_len.is_none_or(|n| n == b.log_len)
                        && b.log_len <= log_len
                        && b.header_log_tail_hash()
                            == log_tail_hash(log, b.log_len)?.as_slice() =>
                {
                    info.from_checkpoint = true;
                    info.checkpoint_log_len = b.log_len;
                    side.vis = (0..b.n_keys).map(|_| AtomicU64::new(0)).collect();
                    side.base = Some(b);
                    info.generation = Some(path);
                    break;
                }
                Err(CkptError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {} // deleted meanwhile
                _ => {
                    info.rejected_checkpoint = true;
                    info.rejected.push(path);
                }
            }
        }
        let from = side.covered_log_len();
        if log_len > from {
            side.replay_stream(log, from, log_len)?;
            info.replayed_bytes = log_len - from;
        }
        Ok((side, info))
    }

    /// Verify the base's whole-body checksum (true without a base).
    pub fn verify_base(&self) -> bool {
        self.base.as_ref().is_none_or(Base::verify_body)
    }

    /// Write a checkpoint of this side table as a new generation in `dir` and return its path.
    /// The table must describe exactly the first `log_len` bytes of `log`.
    ///
    /// Publication protocol (I-IX2):
    /// 1. Write a unique temporary file and fsync it.
    /// 2. Make it read-only.
    /// 3. Rename it to a generation name that no other file has (`frags.<log_len>.<nonce>.ckpt`).
    /// 4. Fsync the directory.
    ///
    /// No published file is ever replaced or modified, which also avoids the Windows failure of
    /// renaming over a file that is mapped (I-IX6). A crash leaves at most a temporary file. It
    /// is never read, and the writer removes it on the next open.
    pub fn write_checkpoint(
        &self,
        dir: &Path,
        log: &mut File,
        log_len: u64,
    ) -> crate::Result<PathBuf> {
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
        let fin = dir.join(gen_name(log_len, n));
        let res = (|| -> crate::Result<()> {
            nmm_core::fault::hit("index.ckpt.create")?;
            let f = File::options().write(true).create_new(true).open(&tmp)?;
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
                start += self.occ_count(f) as u32;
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
            nmm_core::fault::hit("index.ckpt.before_sync")?;
            f.sync_all()?;
            drop(f);
            let mut perm = fs::metadata(&tmp)?.permissions();
            perm.set_readonly(true);
            fs::set_permissions(&tmp, perm)?;
            nmm_core::fault::hit("index.ckpt.before_rename")?;
            if fin.exists() {
                return Err(corrupt("generation name already exists"));
            }
            fs::rename(&tmp, &fin)?;
            nmm_core::fault::hit("index.ckpt.after_rename")?;
            sync_dir(dir);
            Ok(())
        })();
        match res {
            Ok(()) => Ok(fin),
            Err(e) => {
                let _ = remove_file_any(&tmp);
                Err(e)
            }
        }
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

/// Name of a checkpoint generation covering `log_len` log bytes. The nonce mixes the process id,
/// a per-process counter and the clock, so two writers, or one writer twice, never produce the
/// same name.
fn gen_name(log_len: u64, n: u64) -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(&std::process::id().to_le_bytes());
    h.update(&n.to_le_bytes());
    h.update(&t.to_le_bytes());
    let nonce = u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap());
    format!("frags.{log_len:016x}.{nonce:016x}.ckpt")
}

/// Parse a generation name into the log length it covers.
fn parse_gen_name(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("frags.")?.strip_suffix(".ckpt")?;
    let (len, nonce) = rest.split_once('.')?;
    if len.len() != 16 || nonce.len() != 16 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(len, 16).ok()
}

/// Checkpoint candidates for a committed log of `log_len` bytes, best first:
/// 1. generations whose named length is at most `log_len`, newest first;
/// 2. then the Phase 1.3 `frags.ckpt`, whose length is known only after it is opened.
///
/// Generations named beyond `log_len` cannot belong to this log and are not candidates.
fn candidates(dir: &Path, log_len: u64) -> Vec<(Option<u64>, PathBuf)> {
    let mut v: Vec<(Option<u64>, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(l) = parse_gen_name(name) {
                if l <= log_len {
                    v.push((Some(l), e.path()));
                }
            }
        }
    }
    v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let legacy = dir.join(CKPT_FILE);
    if legacy.exists() {
        v.push((None, legacy));
    }
    v
}

/// `(log_len, file size)` of the newest generation in `dir` by name (`(0, 0)` without one).
/// Used only for admission estimates, so nothing here is validated.
pub(crate) fn newest_generation(dir: &Path) -> (u64, u64) {
    match candidates(dir, u64::MAX).into_iter().next() {
        Some((l, p)) => (
            l.unwrap_or(0),
            fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        ),
        None => (0, 0),
    }
}

/// What [`gc_generations`] removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GcInfo {
    pub removed: u32,
    pub failed: u32,
}

/// Writer-only cleanup of a partition directory (I-IX5). It removes every checkpoint
/// generation except `keep`: superseded, rejected and future-named generations, the legacy
/// `frags.ckpt` unless it is `keep`, and leftover temporary files. Readers in other processes
/// that still map a removed generation keep a valid mapping on Unix, because unlink does not
/// free a mapped inode. On Windows the removal fails while the file is mapped, is counted in
/// `failed`, and is retried on the next call.
pub(crate) fn gc_generations(dir: &Path, keep: Option<&Path>) -> GcInfo {
    let mut g = GcInfo::default();
    let Ok(rd) = fs::read_dir(dir) else { return g };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let is_gen = parse_gen_name(name).is_some() || name == CKPT_FILE;
        let is_tmp = name.starts_with("frags.ckpt.") && name.ends_with(".tmp");
        if !(is_gen || is_tmp) || keep.is_some_and(|k| k == e.path()) {
            continue;
        }
        match remove_file_any(&e.path()) {
            Ok(()) => g.removed += 1,
            Err(_) => g.failed += 1,
        }
    }
    if g.removed > 0 {
        sync_dir(dir);
    }
    g
}

/// Remove a file even when it is read-only. Windows refuses to delete files with the
/// read-only attribute, which every published generation has.
fn remove_file_any(p: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if let Ok(m) = fs::metadata(p) {
        let mut perm = m.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        let _ = fs::set_permissions(p, perm);
    }
    fs::remove_file(p)
}

fn is_truncation(e: &nmm_core::Error) -> bool {
    matches!(e, nmm_core::Error::Corrupt(m) if m.starts_with("truncated") || m == "length prefix exceeds input")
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
    // Miri cannot fsync a directory descriptor. Durability is not what Miri checks, so under
    // Miri this is a no-op and the rest of the publication path still runs (PHASE1.4 C3).
    #[cfg(all(unix, not(miri)))]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(any(not(unix), miri))]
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

/// Entry points for the cargo-fuzz targets in `fuzz/` and the Miri tests. They drive the same
/// parser and replay code that production uses, on heap bytes.
#[doc(hidden)]
pub mod fuzz_api {
    use super::*;

    /// Parse `b` as a checkpoint. If it validates, call every accessor over the whole table, as
    /// a search or a checkpoint rewrite would. Returns whether it validated.
    pub fn checkpoint(b: &[u8]) -> bool {
        let Ok(base) = Base::parse_heap(b.to_vec()) else {
            return false;
        };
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
        let _ = side.heap_bytes();
        true
    }

    /// Replay `b` as a side log, both whole and split at `split`. The streaming path must
    /// agree with the one-shot path: the same table, or an error in both.
    pub fn side_log(b: &[u8], split: usize) -> bool {
        let mut a = NsSide::default();
        let ra = a.replay(b);
        let mut s = NsSide::default();
        let cut = split.min(b.len());
        let rs = s.replay_prefix(&b[..cut], false).and_then(|used| {
            let mut rest = b[used..cut].to_vec();
            rest.extend_from_slice(&b[cut..]);
            s.replay_prefix(&rest, true).map(|_| ())
        });
        assert_eq!(
            ra.is_ok(),
            rs.is_ok(),
            "streaming and one-shot replay disagree on validity"
        );
        if ra.is_ok() {
            assert_eq!(
                (a.n_keys(), a.n_frags(), a.n_occs()),
                (s.n_keys(), s.n_frags(), s.n_occs())
            );
            for f in 0..a.n_frags() as u32 {
                assert!(a.occs(f).eq(s.occs(f)));
            }
        }
        ra.is_ok()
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

    /// Overwrite a (read-only) checkpoint file in a test.
    fn put(p: &Path, b: &[u8]) {
        let _ = remove_file_any(p);
        fs::write(p, b).unwrap();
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
        // Miri interprets every instruction, so it runs a few seeds; native runs keep all 40.
        let seeds = if cfg!(miri) { 3 } else { 40 };
        for seed in 0..seeds {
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
            for _round in 0..6 {
                let mut log = Enc::new();
                let n = rng.random_range(0..200);
                random_ops(&mut rng, &mut s, &mut m, &mut log, n);
                logf.seek(SeekFrom::End(0)).unwrap();
                logf.write_all(&log.buf).unwrap();
                let len = logf.stream_position().unwrap();
                if rng.random_bool(0.5) {
                    let ck = s.write_checkpoint(d.path(), &mut logf, len).unwrap();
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
                let (r, info) = NsSide::load(d.path(), &mut logf, len).unwrap();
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
        let ck = s.write_checkpoint(d.path(), &mut logf, len).unwrap();
        let good = fs::read(&ck).unwrap();
        let want = snapshot(&s);

        // every single-byte header corruption and a sample of body flips: never accepted silently
        // in the header; body flips are caught by verify_base (lazy body checksum, I-IX3).
        // Miri interprets every load, so it samples the bytes more sparsely.
        let stride = if cfg!(miri) { 61 } else { 7 };
        for i in (0..good.len()).step_by(stride) {
            let mut b = good.clone();
            b[i] ^= 0x41;
            put(&ck, &b);
            match NsSide::load(d.path(), &mut logf, len) {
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
        put(&ck, &good[..good.len() - 3]);
        let (r, info) = NsSide::load(d.path(), &mut logf, len).unwrap();
        assert!(info.rejected_checkpoint && !info.from_checkpoint);
        assert_eq!(snapshot(&r), want);
        // checkpoint of another log of the same length (not bound to this log)
        put(&ck, &good);
        let mut other = fs::read(&logp).unwrap();
        let last = other.len() - 1;
        other[last] ^= 1;
        let op = d.path().join("other.log");
        fs::write(&op, &other).unwrap();
        let mut of = File::options().read(true).write(true).open(&op).unwrap();
        let (_, info) = NsSide::load(d.path(), &mut of, len).unwrap_or_else(|_| {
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
        let (r, info) = NsSide::load(d.path(), &mut logf, len - 1).unwrap_or_else(|_| {
            (
                NsSide::default(),
                LoadInfo {
                    rejected_checkpoint: true,
                    ..Default::default()
                },
            )
        });
        // a generation named beyond the committed log is not even a candidate
        assert!(!info.from_checkpoint);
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
        let ck = s
            .write_checkpoint(d.path(), &mut logf, log.buf.len() as u64)
            .unwrap();
        let good = fs::read(ck).unwrap();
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
