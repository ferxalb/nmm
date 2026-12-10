//! Bounded-memory content-defined chunking (FastCDC 2020, normalized level 1).
//!
//! Input is consumed through a fixed window buffer. FastCDC cut points depend only on bytes since
//! the previous cut, so chunking window-by-window and carrying the unfinished tail forward yields
//! exactly the same boundaries as chunking the whole input in memory (property-tested below).

use fastcdc::v2020::{FastCDC, Normalization};
use std::io::Read;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ChunkParams {
    pub min: u32,
    pub avg: u32,
    pub max: u32,
}
impl ChunkParams {
    pub const DEFAULT: ChunkParams = ChunkParams { min: 16 * 1024, avg: 64 * 1024, max: 256 * 1024 };
    pub fn validate(&self) -> crate::Result<()> {
        if !(64 <= self.min && self.min <= self.avg && self.avg <= self.max && self.max <= 4 << 20 && self.avg >= 256) {
            return Err(crate::Error::invalid(format!("bad chunk params {self:?}")));
        }
        Ok(())
    }
}

/// Chunk boundaries of an in-memory buffer (reference implementation).
pub fn chunk_all(data: &[u8], p: ChunkParams) -> Vec<(usize, usize)> {
    FastCDC::with_level(data, p.min as usize, p.avg as usize, p.max as usize, Normalization::Level1)
        .map(|c| (c.offset, c.length))
        .collect()
}

/// Streaming chunker holding at most `window` bytes.
pub struct StreamChunker<R: Read> {
    src: R,
    p: ChunkParams,
    pub buf: Vec<u8>,
    filled: usize,
    eof: bool,
    pub total_read: u64,
}

impl<R: Read> StreamChunker<R> {
    pub fn new(src: R, p: ChunkParams, window: usize) -> Self {
        Self::with_buffer(src, p, window, Vec::new())
    }

    /// Reuse a caller-owned buffer (avoids a large allocation per object; see `into_buffer`).
    pub fn with_buffer(src: R, p: ChunkParams, window: usize, mut buf: Vec<u8>) -> Self {
        let window = window.max(2 * p.max as usize);
        if buf.len() != window {
            buf = vec![0u8; window];
        }
        StreamChunker { src, p, buf, filled: 0, eof: false, total_read: 0 }
    }

    pub fn into_buffer(self) -> Vec<u8> {
        self.buf
    }

    /// Fill the window and compute the next batch of complete chunks. Returns `(start, len)` pairs
    /// into `self.buf`; call [`StreamChunker::consume`] with the returned end before the next call.
    /// An empty batch means end of input.
    pub fn next_batch(&mut self, out: &mut Vec<(usize, usize)>) -> std::io::Result<usize> {
        out.clear();
        while !self.eof && self.filled < self.buf.len() {
            match self.src.read(&mut self.buf[self.filled..]) {
                Ok(0) => self.eof = true,
                Ok(n) => {
                    self.filled += n;
                    self.total_read += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if self.filled == 0 {
            return Ok(0);
        }
        let data = &self.buf[..self.filled];
        let cdc = FastCDC::with_level(data, self.p.min as usize, self.p.avg as usize, self.p.max as usize, Normalization::Level1);
        let mut start = 0;
        while start < self.filled {
            let (_, end) = cdc.cut(start, self.filled - start);
            let len = end - start;
            if !self.eof && end == self.filled && len < self.p.max as usize {
                break; // unfinished tail: the true cut may lie beyond the window
            }
            out.push((start, len));
            start = end;
        }
        Ok(start)
    }

    pub fn consume(&mut self, end: usize) {
        self.buf.copy_within(end..self.filled, 0);
        self.filled -= end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn stream(data: &[u8], p: ChunkParams, window: usize, read_size: usize) -> Vec<(usize, usize)> {
        struct Dribble<'a>(&'a [u8], usize);
        impl Read for Dribble<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = b.len().min(self.1).min(self.0.len());
                b[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let mut sc = StreamChunker::new(Dribble(data, read_size), p, window);
        let mut out = Vec::new();
        let mut res = Vec::new();
        let mut base = 0;
        loop {
            let end = sc.next_batch(&mut out).unwrap();
            if out.is_empty() {
                break;
            }
            res.extend(out.iter().map(|&(s, l)| (base + s, l)));
            base += end;
            sc.consume(end);
        }
        res
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn streaming_equals_in_memory(seed in any::<u64>(), len in 0usize..400_000, rs in 1usize..70_000, redundant in any::<bool>()) {
            let mut x = seed | 1;
            let mut data: Vec<u8> = (0..len).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % 26) as u8 + b'a' }).collect();
            if redundant && len > 1000 { let h = len / 2; let (a, b) = data.split_at_mut(h); let m = a.len().min(b.len()); b[..m].copy_from_slice(&a[..m]); }
            let p = ChunkParams { min: 2048, avg: 8192, max: 32768 };
            let expect = chunk_all(&data, p);
            prop_assert_eq!(stream(&data, p, 70_000, rs), expect.clone());
            prop_assert_eq!(expect.iter().map(|c| c.1).sum::<usize>(), len);
        }
    }
}
