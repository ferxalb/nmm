//! Immutable segment files.
//!
//! ```text
//! offset 0        : magic "NMMSEG\0\x01" (8 bytes)
//! 8 ..            : frames — independently compressed chunk payloads, back to back
//! entries_off ..  : n × 48-byte entries { chunk_id[32] | frame_off u64 | clen u32 | ulen:24|codec:8 u32 }
//! records_off ..  : zstd-compressed catalog records (may be empty)
//! len-80 ..       : trailer { entries_off u64 | n u64 | records_off u64 | records_clen u64 |
//!                             records_ulen u64 | checksum[32] | magic "NMMSEGFT" }
//! ```
//! `checksum` = BLAKE3 over `[entries_off, len-40)` i.e. entries + records + the five trailer
//! integers. The segment's name is the hex of the first 16 checksum bytes, so names are
//! content-addressed and re-uploading the same segment is idempotent.
//!
//! Opening a segment costs one read of the trailer and one read of the footer; reading a chunk
//! costs one positioned read of exactly `clen` bytes. Frame payload integrity is checked by
//! re-deriving the chunk id from the decoded bytes (content addressing), not by a separate CRC.

use crate::codec::{Codec, MAX_FRAME};
use crate::enc::Dec;
use crate::{Error, Hash32, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"NMMSEG\0\x01";
pub const TRAILER_MAGIC: &[u8; 8] = b"NMMSEGFT";
pub const TRAILER_LEN: u64 = 80;
pub const ENTRY_LEN: usize = 48;
/// Upper bound on records block size accepted when parsing (bomb protection).
pub const MAX_RECORDS: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: Hash32,
    pub off: u64,
    pub clen: u32,
    pub ulen: u32,
    pub codec: Codec,
    /// Byte offset of this chunk inside its decoded frame (0 unless `codec == ZstdGroup`).
    pub inner: u32,
    /// Decoded length of the whole frame (== `ulen` unless `codec == ZstdGroup`).
    pub flen: u32,
}

pub struct Footer {
    pub id: String,
    pub entries: Vec<Entry>,
    pub records: Vec<u8>,
    pub file_len: u64,
}

pub fn segment_key(id: &str) -> String {
    format!("seg/{id}.nseg")
}

/// Streaming writer for a segment staged in a local temporary file.
pub struct SegmentWriter {
    path: PathBuf,
    out: BufWriter<File>,
    pos: u64,
    entries: Vec<Entry>,
    frame_bytes: u64,
}

impl SegmentWriter {
    pub fn create(path: &Path) -> Result<Self> {
        let f = File::options().write(true).create_new(true).open(path)?;
        // 64 KiB stays below large-allocation mmap thresholds (eliminating per-commit mmap/munmap
        // on small commits) while still batching large segments into efficient 64 KiB OS writes.
        let mut out = BufWriter::with_capacity(64 << 10, f);
        out.write_all(MAGIC)?;
        Ok(SegmentWriter { path: path.to_owned(), out, pos: 8, entries: Vec::new(), frame_bytes: 0 })
    }
    pub fn frame_bytes(&self) -> u64 {
        self.frame_bytes
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Append one frame; returns its offset.
    pub fn append(&mut self, id: Hash32, codec: Codec, payload: &[u8], ulen: u32) -> Result<u64> {
        if ulen as usize > MAX_FRAME || payload.len() > u32::MAX as usize {
            return Err(Error::Limit("frame too large".into()));
        }
        let off = self.pos;
        self.out.write_all(payload)?;
        self.pos += payload.len() as u64;
        self.frame_bytes += payload.len() as u64;
        self.entries.push(Entry { id, off, clen: payload.len() as u32, ulen, codec, inner: 0, flen: ulen });
        Ok(off)
    }
    /// Append one zstd frame holding `members` (id, decoded length) back to back. Members become
    /// consecutive entries sharing the frame's extent; returns (offset, frame decoded length).
    pub fn append_group(&mut self, members: &[(Hash32, u32)], payload: &[u8]) -> Result<(u64, u32)> {
        let flen: u64 = members.iter().map(|m| m.1 as u64).sum();
        if flen as usize > MAX_FRAME || payload.len() > u32::MAX as usize || members.is_empty() {
            return Err(Error::Limit("group frame too large".into()));
        }
        let off = self.pos;
        self.out.write_all(payload)?;
        self.pos += payload.len() as u64;
        self.frame_bytes += payload.len() as u64;
        let mut inner = 0u32;
        for &(id, ulen) in members {
            self.entries.push(Entry { id, off, clen: payload.len() as u32, ulen, codec: Codec::ZstdGroup, inner, flen: flen as u32 });
            inner += ulen;
        }
        Ok((off, flen as u32))
    }
    /// Write footer + trailer, fsync, and return (staged path, segment id, file length).
    pub fn finish(self, records: &[u8]) -> Result<(PathBuf, String, u64)> {
        let (path, id, len, _) = self.finish_with_entries(records)?;
        Ok((path, id, len))
    }

    /// Like [`finish`], also returning the written footer entries so callers (e.g. split-phase
    /// merge preparation) can install the segment without re-reading its footer from storage.
    pub fn finish_with_entries(mut self, records: &[u8]) -> Result<(PathBuf, String, u64, Vec<Entry>)> {
        let mut h = blake3::Hasher::new();
        let entries_off = self.pos;
        let mut ebuf = Vec::with_capacity(self.entries.len() * ENTRY_LEN);
        for e in &self.entries {
            ebuf.extend_from_slice(&e.id.0);
            ebuf.extend_from_slice(&e.off.to_le_bytes());
            ebuf.extend_from_slice(&e.clen.to_le_bytes());
            ebuf.extend_from_slice(&(e.ulen | ((e.codec as u32) << 24)).to_le_bytes());
        }
        let rec_c = if records.is_empty() { Vec::new() } else { crate::codec::compress_zstd(records, 3)? };
        let records_off = entries_off + ebuf.len() as u64;
        let mut t = Vec::with_capacity(TRAILER_LEN as usize);
        t.extend_from_slice(&entries_off.to_le_bytes());
        t.extend_from_slice(&(self.entries.len() as u64).to_le_bytes());
        t.extend_from_slice(&records_off.to_le_bytes());
        t.extend_from_slice(&(rec_c.len() as u64).to_le_bytes());
        t.extend_from_slice(&(records.len() as u64).to_le_bytes());
        h.update(&ebuf);
        h.update(&rec_c);
        h.update(&t);
        let sum = *h.finalize().as_bytes();
        t.extend_from_slice(&sum);
        t.extend_from_slice(TRAILER_MAGIC);
        self.out.write_all(&ebuf)?;
        self.out.write_all(&rec_c)?;
        self.out.write_all(&t)?;
        let f = self.out.into_inner().map_err(|e| e.into_error())?;
        f.sync_all()?;
        let len = records_off + rec_c.len() as u64 + TRAILER_LEN;
        Ok((self.path, Hash32(sum).to_hex()[..32].to_string(), len, self.entries))
    }
}

/// Parse and verify a trailer; returns (entries_off, footer_len_to_read) i.e. where the footer starts.
pub fn parse_trailer(t: &[u8], file_len: u64) -> Result<(u64, u64)> {
    if t.len() as u64 != TRAILER_LEN || &t[72..80] != TRAILER_MAGIC {
        return Err(Error::corrupt("bad segment trailer magic"));
    }
    let mut d = Dec::new(&t[..40]);
    let entries_off = d.u64()?;
    let n = d.u64()?;
    let records_off = d.u64()?;
    let rclen = d.u64()?;
    let _rulen = d.u64()?;
    let expect_records_off = n.checked_mul(ENTRY_LEN as u64).and_then(|x| x.checked_add(entries_off));
    let end = records_off.checked_add(rclen).and_then(|x| x.checked_add(TRAILER_LEN));
    if entries_off < 8 || expect_records_off != Some(records_off) || end != Some(file_len) {
        return Err(Error::corrupt("segment trailer offsets inconsistent with file length"));
    }
    Ok((entries_off, file_len - entries_off))
}

/// Parse footer bytes (from `entries_off` to end of file, trailer included) and verify checksum.
pub fn parse_footer(footer: &[u8], expected_id: Option<&str>) -> Result<Footer> {
    let flen = footer.len();
    if (flen as u64) < TRAILER_LEN {
        return Err(Error::corrupt("segment footer too short"));
    }
    let t = &footer[flen - TRAILER_LEN as usize..];
    if &t[72..80] != TRAILER_MAGIC {
        return Err(Error::corrupt("bad segment trailer magic"));
    }
    let mut d = Dec::new(&t[..40]);
    let entries_off = d.u64()?;
    let n = d.u64()?;
    let records_off = d.u64()?;
    let rclen = d.u64()?;
    let rulen = d.u64()?;
    let ebytes = n.checked_mul(ENTRY_LEN as u64).ok_or_else(|| Error::corrupt("entry count overflow"))?;
    if ebytes + rclen + TRAILER_LEN != flen as u64 || records_off != entries_off + ebytes {
        return Err(Error::corrupt("segment footer length mismatch"));
    }
    let mut h = blake3::Hasher::new();
    h.update(&footer[..flen - 40]);
    let sum = h.finalize();
    if sum.as_bytes() != &t[40..72] {
        return Err(Error::corrupt("segment footer checksum mismatch"));
    }
    let id = Hash32(*sum.as_bytes()).to_hex()[..32].to_string();
    if let Some(e) = expected_id {
        if e != id {
            return Err(Error::corrupt(format!("segment id mismatch: name {e}, content {id}")));
        }
    }
    let mut entries: Vec<Entry> = Vec::with_capacity(n as usize);
    // Group frames: consecutive ZstdGroup entries with the same extent form one frame.
    let mut grp_start = 0usize;
    for raw in footer[..ebytes as usize].chunks_exact(ENTRY_LEN) {
        let mut d = Dec::new(raw);
        let id = d.hash()?;
        let off = d.u64()?;
        let clen = d.u32()?;
        let w = d.u32()?;
        let ulen = w & 0x00ff_ffff;
        let codec = Codec::from_u8((w >> 24) as u8)?;
        if off < 8 || off.checked_add(clen as u64).map(|e| e > entries_off).unwrap_or(true) {
            return Err(Error::corrupt("frame extent outside frame area"));
        }
        if codec == Codec::Raw && clen != ulen {
            return Err(Error::corrupt("raw frame length mismatch"));
        }
        let mut inner = 0u32;
        if codec == Codec::ZstdGroup {
            match entries.last() {
                Some(p) if p.codec == Codec::ZstdGroup && p.off == off && p.clen == clen => {
                    inner = p.inner.checked_add(p.ulen).ok_or_else(|| Error::corrupt("group overflow"))?;
                }
                _ => grp_start = entries.len(),
            }
            if inner as usize + ulen as usize > MAX_FRAME {
                return Err(Error::corrupt("group frame exceeds MAX_FRAME"));
            }
        }
        entries.push(Entry { id, off, clen, ulen, codec, inner, flen: ulen });
        if codec == Codec::ZstdGroup {
            let total = inner + ulen;
            for e in &mut entries[grp_start..] {
                e.flen = total;
            }
        }
    }
    let records = if rclen == 0 {
        Vec::new()
    } else {
        if rulen > MAX_RECORDS {
            return Err(Error::Limit("records block too large".into()));
        }
        let rc = &footer[ebytes as usize..(ebytes + rclen) as usize];
        let mut out = vec![0u8; rulen as usize];
        crate::codec::decompress_zstd_exact(rc, &mut out)
            .map_err(|e| Error::corrupt(format!("records: {e}")))?;
        out
    };
    Ok(Footer { id, entries, records, file_len: entries_off + flen as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn write_parse_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SegmentWriter::create(&dir.path().join("a")).unwrap();
        w.append(Hash32([1; 32]), Codec::Raw, b"hello", 5).unwrap();
        w.append(Hash32([2; 32]), Codec::Raw, b"world!", 6).unwrap();
        let (p, id, len) = w.finish(b"records here").unwrap();
        let bytes = std::fs::read(p).unwrap();
        assert_eq!(bytes.len() as u64, len);
        let (eo, flen) = parse_trailer(&bytes[bytes.len() - 80..], len).unwrap();
        let f = parse_footer(&bytes[eo as usize..], Some(&id)).unwrap();
        assert_eq!(flen as usize, bytes.len() - eo as usize);
        assert_eq!(f.entries.len(), 2);
        assert_eq!(f.records, b"records here");
        let e = f.entries[1];
        assert_eq!(&bytes[e.off as usize..(e.off + e.clen as u64) as usize], b"world!");
        // Every single-bit flip in the footer is detected.
        for i in eo as usize..bytes.len() {
            let mut b = bytes.clone();
            b[i] ^= 0x10;
            let r = parse_trailer(&b[b.len() - 80..], len).and_then(|(eo2, _)| parse_footer(&b[eo2 as usize..], Some(&id)));
            assert!(r.is_err(), "flip at {i} undetected");
        }
    }

    proptest! {
        #[test]
        fn parse_never_panics(data in proptest::collection::vec(any::<u8>(), 0..600)) {
            let _ = parse_footer(&data, None);
            if data.len() >= 80 { let _ = parse_trailer(&data[data.len()-80..], data.len() as u64); }
        }
    }
}
