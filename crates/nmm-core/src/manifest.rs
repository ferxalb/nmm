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
    /// Identity of the operation that published this manifest (Phase 1.5, R-5): a commit,
    /// compaction or merge. A writer whose publication outcome is ambiguous re-reads
    /// `manifest/<seq>` and compares this field to decide whether *its* operation won.
    ///
    /// Format contract: additive and optional. The format number stays 1. It is omitted when
    /// empty, so manifests written before Phase 1.5 decode with `op == ""`. Binaries before
    /// Phase 1.5 ignore the field, because the manifest struct does not deny unknown fields
    /// (`manifest_with_op_decodes_under_the_phase_1_4_schema`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub op: String,
}

pub fn manifest_key(seq: u64) -> String {
    format!("manifest/{seq:020}.json")
}

pub fn encode(m: &Manifest) -> Vec<u8> {
    // Pre-size for JSON envelope + ~88 bytes per SegRef + "\n" + 64 hex bytes + "\n".
    let mut out = Vec::with_capacity(128 + m.segments.len() * 88 + 66);
    serde_json::to_writer(&mut out, m).expect("manifest serializes");
    let digest = blake3::hash(&out);
    let hex = digest.to_hex();
    out.reserve(66);
    out.push(b'\n');
    out.extend_from_slice(hex.as_bytes());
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
        let m = Manifest { format: FORMAT, seq: 3, ts_ms: 1, writer: "w".into(), segments: vec![SegRef { id: "ab".into(), bytes: 1, chunks: 1, seq: 2 }], op: String::new() };
        let e = encode(&m);
        assert_eq!(decode(&e).unwrap(), m);
        for cut in 0..e.len() - 1 {
            assert!(decode(&e[..cut]).is_err(), "torn at {cut}");
        }
    }

    /// The Phase 1.4 manifest schema, copied verbatim (without `op`).
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct ManifestP14 {
        format: u32,
        seq: u64,
        ts_ms: u64,
        writer: String,
        segments: Vec<SegRef>,
    }

    #[test]
    fn manifest_with_op_decodes_under_the_phase_1_4_schema() {
        let m = Manifest { format: FORMAT, seq: 7, ts_ms: 1, writer: "w".into(), segments: vec![], op: "w/1/00".into() };
        let e = encode(&m);
        let body = std::str::from_utf8(&e).unwrap().split('\n').next().unwrap();
        let old: ManifestP14 = serde_json::from_str(body).unwrap();
        assert_eq!((old.format, old.seq), (FORMAT, 7));
        // and a Phase 1.4 manifest (no `op`) decodes here with an empty op, byte-identical encoding
        let legacy = Manifest { op: String::new(), ..m };
        let le = encode(&legacy);
        assert!(!std::str::from_utf8(&le).unwrap().contains("\"op\""));
        assert_eq!(decode(&le).unwrap().op, "");
    }

    #[test]
    fn single_buffer_encode_is_byte_identical_to_legacy_encoder() {
        fn legacy_encode(m: &Manifest) -> Vec<u8> {
            let body = serde_json::to_vec(m).expect("manifest json");
            let sum = blake3::hash(&body).to_hex();
            let mut out = body;
            out.push(b'\n');
            out.extend_from_slice(sum.as_bytes());
            out.push(b'\n');
            out
        }
        for n in [0usize, 1, 32, 256, 4096] {
            for op in ["", "w-1/42/abcdef", "w\"quote\\slash\nline"] {
                let segs = (0..n)
                    .map(|i| SegRef {
                        id: format!("{i:064x}"),
                        bytes: (i as u64 + 1) * 4096,
                        chunks: (i as u64 % 17) + 1,
                        seq: i as u64 + 1,
                    })
                    .collect();
                let m = Manifest {
                    format: FORMAT,
                    seq: n as u64 + 1,
                    ts_ms: 1_700_000_000_000 + n as u64,
                    writer: "writer-\"1\"".into(),
                    segments: segs,
                    op: op.into(),
                };
                let got = encode(&m);
                let want = legacy_encode(&m);
                assert_eq!(got, want, "n={n} op={op:?}");
                assert_eq!(decode(&got).unwrap(), m);
            }
        }
    }
}
