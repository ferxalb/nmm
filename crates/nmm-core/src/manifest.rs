//! Manifests: the single source of truth for what is committed.
//!
//! `manifest/<seq:020>.json` holds one line of JSON (the body) followed by a line with the
//! BLAKE3 hex digest of the body. A manifest is published with `create_if_absent`, so for each
//! sequence number exactly one writer can win; a commit is acknowledged only after its manifest
//! is durably created. Manifests are never modified after publication.

use crate::backend::Backend;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub const FORMAT: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SegRef {
    pub id: String,
    pub bytes: u64,
    pub chunks: u64,
    /// Manifest sequence that introduced this segment.
    pub seq: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Manifest {
    pub format: u32,
    pub seq: u64,
    pub ts_ms: u64,
    pub writer: String,
    pub segments: Vec<SegRef>,
}

pub fn manifest_key(seq: u64) -> String {
    format!("manifest/{seq:020}.json")
}

pub fn encode(m: &Manifest) -> Vec<u8> {
    let body = serde_json::to_vec(m).expect("manifest serializes");
    let mut out = body.clone();
    out.push(b'\n');
    out.extend_from_slice(blake3::hash(&body).to_hex().as_bytes());
    out.push(b'\n');
    out
}

pub fn decode(b: &[u8]) -> Result<Manifest> {
    let s = std::str::from_utf8(b).map_err(|_| Error::corrupt("manifest not utf-8"))?;
    let mut lines = s.split('\n');
    let body = lines.next().unwrap_or("");
    let sum = lines.next().ok_or_else(|| Error::corrupt("manifest missing checksum (torn write?)"))?;
    if blake3::hash(body.as_bytes()).to_hex().as_str() != sum {
        return Err(Error::corrupt("manifest checksum mismatch"));
    }
    let m: Manifest = serde_json::from_str(body).map_err(|e| Error::corrupt(format!("manifest json: {e}")))?;
    if m.format != FORMAT {
        return Err(Error::corrupt(format!("unsupported manifest format {}", m.format)));
    }
    Ok(m)
}

pub fn parse_seq(key: &str) -> Option<u64> {
    key.strip_prefix("manifest/")?.strip_suffix(".json")?.parse().ok()
}

/// Load the newest manifest that validates. Invalid newer manifests can only be torn,
/// unacknowledged publications (or corruption); they are reported in `skipped`.
pub fn load_latest(b: &dyn Backend) -> Result<(Manifest, Vec<String>)> {
    let mut keys: Vec<(u64, String)> = b.list("manifest/")?.into_iter().filter_map(|k| parse_seq(&k).map(|s| (s, k))).collect();
    keys.sort();
    let mut skipped = Vec::new();
    while let Some((seq, k)) = keys.pop() {
        match b.get(&k).and_then(|bytes| decode(&bytes)) {
            Ok(m) if m.seq == seq => return Ok((m, skipped)),
            Ok(_) => skipped.push(format!("{k}: seq mismatch")),
            Err(e) => skipped.push(format!("{k}: {e}")),
        }
    }
    Err(Error::NotFound("no valid manifest (is this an nmm store? run `nmm init`)".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum_detects_tear() {
        let m = Manifest { format: FORMAT, seq: 3, ts_ms: 1, writer: "w".into(), segments: vec![SegRef { id: "ab".into(), bytes: 1, chunks: 1, seq: 2 }] };
        let e = encode(&m);
        assert_eq!(decode(&e).unwrap(), m);
        for cut in 0..e.len() - 1 {
            assert!(decode(&e[..cut]).is_err(), "torn at {cut}");
        }
    }
}
