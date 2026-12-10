//! Catalog records carried in a commit's final segment.

use crate::enc::{Dec, Enc};
use crate::{Error, Hash32, Result};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkRef {
    pub id: Hash32,
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutRecord {
    pub ns: String,
    pub key: String,
    pub version: u64,
    pub ts_ms: u64,
    pub size: u64,
    pub root: Hash32,
    pub chunks: Arc<[ChunkRef]>,
    pub meta: Vec<(String, String)>,
    /// Original commit manifest sequence (present when rewritten by compaction so `AsOfSeq`
    /// snapshot selectors remain exact; `None` on normal commits, which use the segment's `seq`).
    pub orig_seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Put(PutRecord),
    Delete { ns: String, key: String, version: u64, ts_ms: u64, orig_seq: Option<u64> },
    /// Named snapshot of the store as of manifest sequence `seq` (O(1): no data is copied).
    Snapshot { name: String, seq: u64, ts_ms: u64 },
}

const TAG_PUT: u8 = 1;
const TAG_DEL: u8 = 2;
const TAG_SNAP: u8 = 3;
const TAG_PUT_SEQ: u8 = 4;
const TAG_DEL_SEQ: u8 = 5;

pub fn encode(records: &[Record]) -> Vec<u8> {
    let mut e = Enc::new();
    e.u32(0x4e4d4d52); // "NMMR"
    e.varint(records.len() as u64);
    for r in records {
        match r {
            Record::Put(p) => {
                e.u8(if p.orig_seq.is_some() { TAG_PUT_SEQ } else { TAG_PUT });
                e.str(&p.ns);
                e.str(&p.key);
                e.varint(p.version);
                e.varint(p.ts_ms);
                e.varint(p.size);
                e.hash(&p.root);
                e.varint(p.chunks.len() as u64);
                for c in p.chunks.iter() {
                    e.hash(&c.id);
                    e.varint(c.len as u64);
                }
                e.varint(p.meta.len() as u64);
                for (k, v) in &p.meta {
                    e.str(k);
                    e.str(v);
                }
                if let Some(sq) = p.orig_seq {
                    e.varint(sq);
                }
            }
            Record::Delete { ns, key, version, ts_ms, orig_seq } => {
                e.u8(if orig_seq.is_some() { TAG_DEL_SEQ } else { TAG_DEL });
                e.str(ns);
                e.str(key);
                e.varint(*version);
                e.varint(*ts_ms);
                if let Some(sq) = orig_seq {
                    e.varint(*sq);
                }
            }
            Record::Snapshot { name, seq, ts_ms } => {
                e.u8(TAG_SNAP);
                e.str(name);
                e.varint(*seq);
                e.varint(*ts_ms);
            }
        }
    }
    e.buf
}

pub fn decode(b: &[u8]) -> Result<Vec<Record>> {
    if b.is_empty() {
        return Ok(Vec::new());
    }
    let mut d = Dec::new(b);
    if d.u32()? != 0x4e4d4d52 {
        return Err(Error::corrupt("bad records magic"));
    }
    let n = d.count(3)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        match d.u8()? {
            tag @ (TAG_PUT | TAG_PUT_SEQ) => {
                let ns = d.string()?;
                let key = d.string()?;
                let version = d.varint()?;
                let ts_ms = d.varint()?;
                let size = d.varint()?;
                let root = d.hash()?;
                let nc = d.count(33)?;
                let mut chunks = Vec::with_capacity(nc);
                let mut total = 0u64;
                for _ in 0..nc {
                    let id = d.hash()?;
                    let len = d.varint()?;
                    if len == 0 || len > crate::codec::MAX_FRAME as u64 {
                        return Err(Error::corrupt("chunk length out of range"));
                    }
                    total += len;
                    chunks.push(ChunkRef { id, len: len as u32 });
                }
                if total != size {
                    return Err(Error::corrupt("object size != sum of chunk lengths"));
                }
                let nm = d.count(2)?;
                let mut meta = Vec::with_capacity(nm);
                for _ in 0..nm {
                    meta.push((d.string()?, d.string()?));
                }
                let orig_seq = if tag == TAG_PUT_SEQ { Some(d.varint()?) } else { None };
                out.push(Record::Put(PutRecord { ns, key, version, ts_ms, size, root, chunks: chunks.into(), meta, orig_seq }));
            }
            tag @ (TAG_DEL | TAG_DEL_SEQ) => {
                let ns = d.string()?;
                let key = d.string()?;
                let version = d.varint()?;
                let ts_ms = d.varint()?;
                let orig_seq = if tag == TAG_DEL_SEQ { Some(d.varint()?) } else { None };
                out.push(Record::Delete { ns, key, version, ts_ms, orig_seq });
            }
            TAG_SNAP => out.push(Record::Snapshot { name: d.string()?, seq: d.varint()?, ts_ms: d.varint()? }),
            t => return Err(Error::corrupt(format!("unknown record tag {t}"))),
        }
    }
    if !d.is_empty() {
        return Err(Error::corrupt("trailing bytes after records"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn roundtrip() {
        let r = vec![
            Record::Put(PutRecord { ns: "n".into(), key: "a/b".into(), version: 3, ts_ms: 9, size: 7, root: Hash32([5; 32]),
                chunks: vec![ChunkRef { id: Hash32([1; 32]), len: 3 }, ChunkRef { id: Hash32([2; 32]), len: 4 }].into(),
                meta: vec![("content-type".into(), "text/plain".into())], orig_seq: None }),
            Record::Put(PutRecord { ns: "n".into(), key: "c".into(), version: 1, ts_ms: 10, size: 3, root: Hash32([6; 32]),
                chunks: vec![ChunkRef { id: Hash32([1; 32]), len: 3 }].into(),
                meta: vec![], orig_seq: Some(42) }),
            Record::Delete { ns: "n".into(), key: "x".into(), version: 2, ts_ms: 1, orig_seq: None },
            Record::Delete { ns: "n".into(), key: "y".into(), version: 4, ts_ms: 2, orig_seq: Some(7) },
            Record::Snapshot { name: "s1".into(), seq: 4, ts_ms: 2 },
        ];
        assert_eq!(decode(&encode(&r)).unwrap(), r);
    }
    proptest! {
        #[test]
        fn decode_never_panics(data in proptest::collection::vec(any::<u8>(), 0..400)) {
            let mut d = vec![0x52, 0x4d, 0x4d, 0x4e];
            d.extend(data.iter());
            let _ = decode(&d);
            let _ = decode(&data);
        }
    }
}
