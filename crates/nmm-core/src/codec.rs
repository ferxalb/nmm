//! Adaptive lossless compression of independent frames.
//!
//! Every chunk is compressed independently so any chunk can be decoded alone (random access,
//! selective retrieval). The codec is chosen per chunk:
//! 1. a cheap entropy probe on a sample skips compression for high-entropy data (already
//!    compressed media, encrypted or random bytes) — saving CPU where zstd cannot win;
//! 2. otherwise zstd at the configured level; the result is kept only if it saves ≥ 3%.

use crate::{Error, Result};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    Raw = 0,
    Zstd = 1,
    /// One zstd frame holding several consecutive chunks (shared context). Members are separate
    /// segment entries sharing `off`/`clen`; see `segment` docs. Format feature `group-frames`.
    ZstdGroup = 2,
}
impl Codec {
    pub fn from_u8(v: u8) -> Result<Codec> {
        match v {
            0 => Ok(Codec::Raw),
            1 => Ok(Codec::Zstd),
            2 => Ok(Codec::ZstdGroup),
            _ => Err(Error::corrupt(format!("unknown codec {v}"))),
        }
    }
}

/// Hard upper bound on any frame's decoded size: rejects decompression bombs before allocation.
pub const MAX_FRAME: usize = 16 << 20;

thread_local! {
    static CCTX: RefCell<Option<(i32, zstd::bulk::Compressor<'static>)>> = const { RefCell::new(None) };
    static DCTX: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

/// Shannon entropy (bits/byte) over up to 4 KiB sampled as 8 *contiguous* 512-byte blocks spread
/// across the input. Contiguous blocks matter: a byte-strided sample aliases with structured data
/// (e.g. an even stride over bf16 tensors sees only mantissa bytes, which look random) — a bug
/// found by the E2 model-checkpoint ablation.
pub fn sample_entropy(data: &[u8]) -> f64 {
    if data.is_empty() {
        return 0.0;
    }
    let mut hist = [0u32; 256];
    let mut n = 0u32;
    if data.len() <= 4096 {
        for &b in data {
            hist[b as usize] += 1;
        }
        n = data.len() as u32;
    } else {
        let stride = (data.len() - 512) / 7;
        for k in 0..8 {
            for &b in &data[k * stride..k * stride + 512] {
                hist[b as usize] += 1;
            }
            n += 512;
        }
    }
    let n = n as f64;
    hist.iter().filter(|&&c| c > 0).map(|&c| {
        let p = c as f64 / n;
        -p * p.log2()
    }).sum()
}

/// Entropy above which a sample is treated as incompressible. 4 KiB samples of uniform random
/// data measure ≈7.95 bits/byte; text ≈4.5–5.5; float tensors ≈6–7.5.
pub const ENTROPY_SKIP: f64 = 7.9;

/// Compress `data`; returns codec and payload (payload borrowed when raw).
pub fn compress(data: &[u8], level: i32, entropy_probe: bool, out: &mut Vec<u8>) -> Codec {
    out.clear();
    if data.len() < 64 || (entropy_probe && sample_entropy(data) > ENTROPY_SKIP) {
        return Codec::Raw;
    }
    let bound = zstd::zstd_safe::compress_bound(data.len());
    out.reserve(bound);
    let ok = CCTX.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().map(|(l, _)| *l != level).unwrap_or(true) {
            *c = Some((level, zstd::bulk::Compressor::new(level).expect("zstd cctx")));
        }
        let (_, cc) = c.as_mut().unwrap();
        cc.compress_to_buffer(data, out).is_ok()
    });
    if ok && out.len() + out.len() / 32 < data.len() {
        Codec::Zstd
    } else {
        out.clear();
        Codec::Raw
    }
}

/// Compress a pre-concatenated group of chunks as a single zstd frame. Returns false (and leaves
/// `out` empty) if the frame does not save ≥ 3%, in which case members are stored individually.
pub fn compress_group(data: &[u8], level: i32, out: &mut Vec<u8>) -> bool {
    out.clear();
    out.reserve(zstd::zstd_safe::compress_bound(data.len()));
    let ok = CCTX.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().map(|(l, _)| *l != level).unwrap_or(true) {
            *c = Some((level, zstd::bulk::Compressor::new(level).expect("zstd cctx")));
        }
        c.as_mut().unwrap().1.compress_to_buffer(data, out).is_ok()
    });
    if ok && out.len() + out.len() / 32 < data.len() {
        true
    } else {
        out.clear();
        false
    }
}

/// Decode a frame into `dst`, which must be exactly the recorded decoded length.
pub fn decompress_into(codec: Codec, src: &[u8], dst: &mut [u8]) -> Result<()> {
    if dst.len() > MAX_FRAME {
        return Err(Error::Limit(format!("frame of {} bytes exceeds MAX_FRAME", dst.len())));
    }
    match codec {
        Codec::Raw => {
            if src.len() != dst.len() {
                return Err(Error::corrupt("raw frame length mismatch"));
            }
            dst.copy_from_slice(src);
            Ok(())
        }
        Codec::Zstd | Codec::ZstdGroup => DCTX.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_none() {
                *d = Some(zstd::bulk::Decompressor::new().map_err(Error::Io)?);
            }
            // decompress_to_buffer never writes beyond dst: bounded output, bomb-safe.
            let n = d.as_mut().unwrap().decompress_to_buffer(src, dst)
                .map_err(|e| Error::corrupt(format!("zstd frame: {e}")))?;
            if n != dst.len() {
                return Err(Error::corrupt(format!("frame decoded to {n} bytes, expected {}", dst.len())));
            }
            Ok(())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_skip() {
        let text = b"the quick brown fox jumps over the lazy dog ".repeat(200);
        let mut out = Vec::new();
        let c = compress(&text, 3, true, &mut out);
        assert_eq!(c, Codec::Zstd);
        let mut dst = vec![0u8; text.len()];
        decompress_into(c, &out, &mut dst).unwrap();
        assert_eq!(dst, text);
        // random bytes are skipped by the entropy probe
        let mut x = 0x1234_5678_9abc_def0u64;
        let rnd: Vec<u8> = (0..65536).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
        assert_eq!(compress(&rnd, 3, true, &mut out), Codec::Raw);
        // bf16-like data: random low bytes, low-entropy high bytes; must not be skipped.
        let tensor: Vec<u8> = (0..65536).map(|i| if i % 2 == 0 { rnd[i] } else { 0x3f + (rnd[i] & 1) }).collect();
        assert!(sample_entropy(&tensor) < ENTROPY_SKIP);
        assert_eq!(compress(&tensor, 3, true, &mut out), Codec::Zstd);
    }
    #[test]
    fn bomb_and_mismatch_rejected() {
        let mut out = Vec::new();
        let data = vec![0u8; 100_000];
        assert_eq!(compress(&data, 3, true, &mut out), Codec::Zstd);
        let mut small = vec![0u8; 1000];
        assert!(decompress_into(Codec::Zstd, &out, &mut small).is_err());
        let mut big = vec![0u8; MAX_FRAME + 1];
        assert!(decompress_into(Codec::Zstd, &out, &mut big).is_err());
    }
}
