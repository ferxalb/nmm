//! NMM retrieval: lexical (BM25), exact, metadata and temporal search over content-defined
//! fragments, with budget-aware delivery of verifiable references.
//!
//! # Derived state
//! The index is *derived* from the store and can be deleted and rebuilt at any time. It consists
//! of a Tantivy index (postings only — fragment text is never stored in the index, it is read
//! back from the compressed CAS) and a side log mapping fragment numbers to occurrences
//! `(namespace, key, version, byte range, line)`.
//!
//! Consistency between the two: the side log is appended and fsynced first; then Tantivy commits
//! with a payload `{seq, log_len}`. On open, the side log is truncated to `log_len`, discarding
//! entries from an interrupted update. `seq` is the store manifest sequence the index reflects
//! (its freshness watermark), exposed in every search response.
//!
//! # Fragment dedup
//! Fragments are identified by BLAKE3 of their bytes within a namespace. A fragment that appears
//! in many versions/files is indexed once and carries many occurrences, so indexing N similar
//! versions costs postings for the *changed* fragments only.

pub mod fragment;

use fragment::{fragment, looks_like_text, FragParams};
use nmm_core::enc::{Dec, Enc};
use nmm_core::store::{ObjectInfo, Selector, Store};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, QueryParser, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, Schema, FAST, INDEXED, STRING, TEXT};
use tantivy::{Index as TIndex, IndexReader, ReloadPolicy, TantivyDocument, Term};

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

#[derive(Clone, Copy)]
struct Occ {
    key: u32,
    version: u64,
    off: u64,
    len: u32,
    line: u32,
    next: u32, // linked list of occurrences per fragment; u32::MAX = end
}

#[derive(Default)]
struct Side {
    ns_names: Vec<String>,
    ns_ids: HashMap<String, u32>,
    key_names: Vec<String>,
    key_ids: HashMap<String, u32>,
    frag_ns: Vec<u32>,
    frag_hash: Vec<[u8; 16]>,
    frag_head: Vec<u32>,
    by_hash: HashMap<(u32, [u8; 16]), u32>,
    occs: Vec<Occ>,
}

const T_NS: u8 = 1;
const T_KEY: u8 = 2;
const T_FRAG: u8 = 3;
const T_OCC: u8 = 4;

impl Side {
    fn intern_ns(&mut self, ns: &str, log: &mut Enc) -> u32 {
        if let Some(&i) = self.ns_ids.get(ns) {
            return i;
        }
        let i = self.ns_names.len() as u32;
        self.ns_names.push(ns.to_string());
        self.ns_ids.insert(ns.to_string(), i);
        log.u8(T_NS);
        log.str(ns);
        i
    }
    fn intern_key(&mut self, nsid: u32, key: &str, log: &mut Enc) -> u32 {
        let full = format!("{nsid}\u{0}{key}");
        if let Some(&i) = self.key_ids.get(&full) {
            return i;
        }
        let i = self.key_names.len() as u32;
        self.key_names.push(key.to_string());
        self.key_ids.insert(full, i);
        log.u8(T_KEY);
        log.varint(nsid as u64);
        log.str(key);
        i
    }
    fn add_occ(&mut self, fno: u32, o: Occ) {
        let idx = self.occs.len() as u32;
        let mut o = o;
        o.next = self.frag_head[fno as usize];
        self.frag_head[fno as usize] = idx;
        self.occs.push(o);
    }
    fn replay(&mut self, b: &[u8]) -> std::result::Result<(), nmm_core::Error> {
        let mut d = Dec::new(b);
        let mut key_ns: Vec<u32> = Vec::new();
        while !d.is_empty() {
            match d.u8()? {
                T_NS => {
                    let s = d.string()?;
                    self.ns_ids.insert(s.clone(), self.ns_names.len() as u32);
                    self.ns_names.push(s);
                }
                T_KEY => {
                    let nsid = d.varint()? as u32;
                    let s = d.string()?;
                    self.key_ids.insert(format!("{nsid}\u{0}{s}"), self.key_names.len() as u32);
                    self.key_names.push(s);
                    key_ns.push(nsid);
                }
                T_FRAG => {
                    let nsid = d.varint()? as u32;
                    let h: [u8; 16] = d.take(16)?.try_into().unwrap();
                    let fno = self.frag_ns.len() as u32;
                    self.frag_ns.push(nsid);
                    self.frag_hash.push(h);
                    self.frag_head.push(u32::MAX);
                    self.by_hash.insert((nsid, h), fno);
                }
                T_OCC => {
                    let fno = d.varint()? as u32;
                    let key = d.varint()? as u32;
                    let version = d.varint()?;
                    let off = d.varint()?;
                    let len = d.varint()? as u32;
                    let line = d.varint()? as u32;
                    if fno as usize >= self.frag_head.len() || key as usize >= self.key_names.len() {
                        return Err(nmm_core::Error::corrupt("side log reference out of range"));
                    }
                    self.add_occ(fno, Occ { key, version, off, len, line, next: 0 });
                }
                t => return Err(nmm_core::Error::corrupt(format!("side log tag {t}"))),
            }
        }
        Ok(())
    }
}

#[derive(Serialize, serde::Deserialize, Default, Clone, Copy, Debug)]
struct Payload {
    format: u32,
    seq: u64,
    log_len: u64,
}

pub struct Index {
    dir: PathBuf,
    index: TIndex,
    reader: IndexReader,
    f_fno: Field,
    f_ns: Field,
    f_body: Field,
    side: RwLock<Side>,
    log: Mutex<File>,
    state: Mutex<Payload>,
    pub params: FragParams,
    pub threads: usize,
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
        Query { ns: ns.into(), text: text.into(), k: 10, budget_bytes: 0, exact: false, prefix: None, sel: Selector::Latest,
            since_ms: None, until_ms: None, fetch: true }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct Hit {
    pub score: f32,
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
        fs::create_dir_all(dir.join("tantivy"))?;
        let mut sb = Schema::builder();
        sb.add_u64_field("fno", FAST | INDEXED);
        sb.add_text_field("ns", STRING);
        sb.add_text_field("body", TEXT);
        let schema = sb.build();
        let tdir = dir.join("tantivy");
        let index = if tdir.join("meta.json").exists() { TIndex::open_in_dir(&tdir)? } else { TIndex::create_in_dir(&tdir, schema)? };
        let f_fno = index.schema().get_field("fno")?;
        let f_ns = index.schema().get_field("ns")?;
        let f_body = index.schema().get_field("body")?;
        let metas = index.load_metas()?;
        let payload: Payload = metas.payload.as_deref().and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
        // Truncate the side log to what the last Tantivy commit covers.
        let mut log = File::options().read(true).write(true).create(true).truncate(false).open(dir.join("frags.log"))?;
        let len = log.metadata()?.len();
        if len < payload.log_len {
            return Err(Error::Corrupt(format!("side log shorter ({len}) than committed ({})", payload.log_len)));
        }
        if len > payload.log_len {
            log.set_len(payload.log_len)?;
            log.sync_all()?;
        }
        let mut side = Side::default();
        let bytes = fs::read(dir.join("frags.log"))?;
        side.replay(&bytes[..payload.log_len as usize])?;
        log.seek(SeekFrom::End(0))?;
        let reader = index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?;
        Ok(Index { dir: dir.to_owned(), index, reader, f_fno, f_ns, f_body, side: RwLock::new(side), log: Mutex::new(log),
            state: Mutex::new(payload), params: FragParams::default(), threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8) })
    }

    pub fn indexed_seq(&self) -> u64 {
        self.state.lock().unwrap().seq
    }
    pub fn fragments(&self) -> u64 {
        self.side.read().unwrap().frag_ns.len() as u64
    }
    pub fn occurrences(&self) -> u64 {
        self.side.read().unwrap().occs.len() as u64
    }
    pub fn disk_bytes(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            fs::read_dir(p).map(|rd| rd.flatten().map(|e| {
                let m = e.metadata().unwrap();
                if m.is_dir() { walk(&e.path()) } else { m.len() }
            }).sum()).unwrap_or(0)
        }
        walk(&self.dir)
    }

    /// Bring the index up to the store's current manifest sequence.
    pub fn update(&self, store: &Store) -> Result<UpdateStats> {
        let t0 = Instant::now();
        let mut st = self.state.lock().unwrap(); // serialises updates
        let to = store.seq();
        let mut stats = UpdateStats { from_seq: st.seq, to_seq: to, ..Default::default() };
        if to <= st.seq {
            return Ok(stats);
        }
        let mut todo: Vec<Arc<ObjectInfo>> = store.namespaces().iter().flat_map(|ns| store.all_versions_since(ns, st.seq)).filter(|o| o.seq <= to).collect();
        todo.sort_by_key(|o| (o.seq, o.ns.clone(), o.key.clone(), o.version));
        stats.versions_seen = todo.len() as u64;
        let mut writer: tantivy::IndexWriter<TantivyDocument> = self.index.writer_with_num_threads(self.threads, 64 << 20)?;
        let mut log = Enc::new();
        // Process in bounded batches: read + fragment + hash in parallel, then apply in order.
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
            let mut side = self.side.write().unwrap();
            for (o, p) in todo[i..j].iter().zip(prepared) {
                let Some((data, frags)) = p? else {
                    if !o.deleted {
                        if o.size > MAX_INDEX_OBJECT { stats.skipped_large += 1 } else { stats.skipped_binary += 1 }
                    }
                    continue;
                };
                stats.versions_indexed += 1;
                stats.bytes_scanned += data.len() as u64;
                let nsid = side.intern_ns(&o.ns, &mut log);
                let kid = side.intern_key(nsid, &o.key, &mut log);
                for (f, h) in frags {
                    stats.fragments_total += 1;
                    let fno = match side.by_hash.get(&(nsid, h)) {
                        Some(&n) => n,
                        None => {
                            let fno = side.frag_ns.len() as u32;
                            side.frag_ns.push(nsid);
                            side.frag_hash.push(h);
                            side.frag_head.push(u32::MAX);
                            side.by_hash.insert((nsid, h), fno);
                            log.u8(T_FRAG);
                            log.varint(nsid as u64);
                            log.buf.extend_from_slice(&h);
                            let text = String::from_utf8_lossy(&data[f.off as usize..(f.off + f.len as u64) as usize]);
                            let mut doc = TantivyDocument::default();
                            doc.add_u64(self.f_fno, fno as u64);
                            doc.add_text(self.f_ns, &o.ns);
                            doc.add_text(self.f_body, &text);
                            writer.add_document(doc)?;
                            stats.fragments_new += 1;
                            stats.fragment_bytes_new += f.len as u64;
                            fno
                        }
                    };
                    side.add_occ(fno, Occ { key: kid, version: o.version, off: f.off, len: f.len, line: f.line, next: 0 });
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
        // Durability order: side log first, then the Tantivy commit that references its length.
        let new_len = {
            let mut lf = self.log.lock().unwrap();
            lf.write_all(&log.buf)?;
            lf.sync_all()?;
            lf.stream_position()?
        };
        let payload = Payload { format: 1, seq: to, log_len: new_len };
        let mut pc = writer.prepare_commit()?;
        pc.set_payload(&serde_json::to_string(&payload).unwrap());
        pc.commit()?;
        writer.wait_merging_threads()?;
        self.reader.reload()?;
        *st = payload;
        stats.elapsed_ms = t0.elapsed().as_millis() as u64;
        Ok(stats)
    }

    /// Lexical (BM25) / exact search with metadata + temporal filters and budget-aware delivery.
    pub fn search(&self, store: &Store, q: &Query) -> Result<SearchResponse> {
        let t0 = Instant::now();
        let searcher = self.reader.searcher();
        let mut parser = QueryParser::for_index(&self.index, vec![self.f_body]);
        if q.exact {
            parser.set_conjunction_by_default();
        }
        let (text_q, _errs) = parser.parse_query_lenient(&q.text);
        let side = self.side.read().unwrap();
        // The namespace clause is a dense posting list; intersecting with it defeats block-max
        // WAND pruning (E4 ablation). Fragments are namespace-tagged in the side table, so when a
        // single namespace is indexed the clause is redundant and is dropped.
        let query: Box<dyn tantivy::query::Query> = if side.ns_names.len() <= 1 && !std::env::var("NMM_FORCE_NS_CLAUSE").is_ok_and(|v| v == "1") {
            text_q
        } else {
            let ns_q = TermQuery::new(Term::from_field_text(self.f_ns, &q.ns), IndexRecordOption::Basic);
            Box::new(BooleanQuery::new(vec![(Occur::Must, text_q), (Occur::Must, Box::new(ns_q))]))
        };
        let nsid = side.ns_ids.get(&q.ns).copied();
        let mut hits: Vec<Hit> = Vec::new();
        let mut delivered = 0u64;
        let mut truncated = false;
        let mut examined = 0u64;
        let mut timings = Timings::default();
        let mut seen_fno = std::collections::HashSet::new();
        let mut limit = (q.k * 4).max(16);
        let mut budget_skips = 0usize;
        let mut cols: HashMap<u32, tantivy::columnar::Column<u64>> = HashMap::new();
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
                if Some(side.frag_ns[fno as usize]) != nsid {
                    continue;
                }
                let tr = Instant::now();
                // Visible occurrences of this fragment under the selector and filters.
                let mut first: Option<(Occ, Arc<ObjectInfo>)> = None;
                let mut also = 0u32;
                let mut oi = side.frag_head[fno as usize];
                while oi != u32::MAX {
                    let o = side.occs[oi as usize];
                    oi = o.next;
                    let key = &side.key_names[o.key as usize];
                    if let Some(p) = &q.prefix {
                        if !key.starts_with(p.as_str()) {
                            continue;
                        }
                    }
                    let Ok(info) = store.head(&q.ns, key, q.sel) else { continue };
                    if info.version != o.version
                        || q.since_ms.is_some_and(|s| info.ts_ms < s)
                        || q.until_ms.is_some_and(|u| info.ts_ms > u)
                    {
                        continue;
                    }
                    // Deterministic primary occurrence: smallest (key, offset); the rest count as duplicates.
                    match &first {
                        None => first = Some((o, info)),
                        Some((f, _)) => {
                            also += 1;
                            if (key.as_str(), o.off) < (side.key_names[f.key as usize].as_str(), f.off) {
                                first = Some((o, info));
                            }
                        }
                    }
                }
                timings.resolve_us += tr.elapsed().as_micros() as u64;
                let Some((o, info)) = first else { continue };
                if q.budget_bytes > 0 && delivered + o.len as u64 > q.budget_bytes as u64 {
                    truncated = true;
                    // A smaller, lower-ranked fragment may still fit, but stop looking once the
                    // remainder is tiny or after 2k misses (bounded work; found by E4 p95 regression).
                    budget_skips += 1;
                    if q.budget_bytes as u64 - delivered < 256 || budget_skips >= 2 * q.k.max(4) {
                        break 'outer;
                    }
                    continue;
                }
                let tf = Instant::now();
                let text = if q.fetch || q.exact {
                    let b = store.read_range(&info, o.off, o.len as u64)?;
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
                    key: info.key.clone(),
                    version: o.version,
                    reference: format!("nmm://{}/{}?v={}#bytes={}-{}&root={}", q.ns, info.key, o.version, o.off, o.off + o.len as u64, info.root.short()),
                    offset: o.off,
                    len: o.len,
                    line: o.line,
                    object_root: info.root.to_hex(),
                    fragment: side.frag_hash[fno as usize].iter().map(|b| format!("{b:02x}")).collect(),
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
        let store_seq = store.seq();
        let index_seq = self.indexed_seq();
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
