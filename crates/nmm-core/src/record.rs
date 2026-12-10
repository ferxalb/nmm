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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Put(PutRecord),
    Delete { ns: String, key: String, version: u64, ts_ms: u64 },
    /// Named snapshot of the store as of manifest sequence `seq` (O(1): no data is copied).
    Snapshot { name: String, seq: u64, ts_ms: u64 },
}

const TAG_PUT: u8 = 1;
const TAG_DEL: u8 = 2;
const TAG_SNAP: u8 = 3;

pub fn encode(records: &[Record]) -> Vec<u8> {
    let mut e = Enc::new();
    e.u32(0x4e4d4d52); // "NMMR"
    e.varint(records.len() as u64);
    for r in records {
        match r {
            Record::Put(p) => {
                e.u8(TAG_PUT);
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
            }
            Record::Delete { ns, key, version, ts_ms } => {
                e.u8(TAG_DEL);
                e.str(ns);
                e.str(key);
                e.varint(*version);
                e.varint(*ts_ms);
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
            TAG_PUT => {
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
                out.push(Record::Put(PutRecord { ns, key, version, ts_ms, size, root, chunks: chunks.into(), meta }));
            }
            TAG_DEL => out.push(Record::Delete { ns: d.string()?, key: d.string()?, version: d.varint()?, ts_ms: d.varint()? }),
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
                meta: vec![("content-type".into(), "text/plain".into())] }),
            Record::Delete { ns: "n".into(), key: "x".into(), version: 2, ts_ms: 1 },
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
