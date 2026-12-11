//! Content-defined, line-aligned fragmentation for retrieval.
//!
//! Storage chunks (≈64 KiB) are too coarse to hand to an agent. Retrieval units ("fragments")
//! are ≈0.5–2 KiB, aligned to line boundaries, and — like FastCDC chunks — their boundaries are
//! decided by the *content* of lines, not by absolute offsets. An edit therefore only changes the
//! fragments around it; untouched fragments keep identical bytes and hashes across versions, so
//! the search index can deduplicate them (indexed once, referenced by many versions).

/// A fragment: byte range within the object plus the 1-based first line number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frag {
    pub off: u64,
    pub len: u32,
    pub line: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FragParams {
    pub min: usize,
    pub max: usize,
    /// A cut is allowed after a line whose hash ≡ 0 mod `divisor` once `min` bytes accumulated.
    pub divisor: u64,
}
impl Default for FragParams {
    fn default() -> Self {
        FragParams {
            min: 384,
            max: 2048,
            divisor: 8,
        }
    }
}

#[inline]
fn line_hash(b: &[u8]) -> u64 {
    // FNV-1a over the line with surrounding whitespace trimmed (indentation changes do not move
    // cut points), finalised with a murmur-style mix.
    let t = b.trim_ascii();
    let mut h: u64 = 0xcbf29ce484222325;
    for &c in t {
        h ^= c as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^ (h >> 33)
}

/// Split `data` into fragments covering it exactly, in order.
pub fn fragment(data: &[u8], p: FragParams) -> Vec<Frag> {
    let mut out = Vec::with_capacity(data.len() / 1024 + 1);
    let (mut start, mut pos) = (0usize, 0usize);
    let (mut line_no, mut frag_line) = (1u32, 1u32);
    let emit = |out: &mut Vec<Frag>, s: usize, e: usize, line: u32| {
        out.push(Frag {
            off: s as u64,
            len: (e - s) as u32,
            line,
        })
    };
    while pos < data.len() {
        let nl = memchr::memchr(b'\n', &data[pos..])
            .map(|i| pos + i + 1)
            .unwrap_or(data.len());
        if nl - pos > p.max {
            // Over-long line: flush accumulated lines, then split the line at whitespace.
            if start < pos {
                emit(&mut out, start, pos, frag_line);
                start = pos;
            }
            frag_line = line_no;
            while nl - start > p.max {
                let mut cut = start + p.max;
                let lo = cut.saturating_sub(256).max(start + 1);
                if let Some(i) = data[lo..cut].iter().rposition(|c| c.is_ascii_whitespace()) {
                    cut = lo + i + 1;
                }
                while cut > start + 1 && (data[cut] & 0xC0) == 0x80 {
                    cut -= 1; // never split inside a UTF-8 sequence
                }
                emit(&mut out, start, cut, frag_line);
                start = cut;
            }
        }
        let acc = nl - start;
        let cut_here = (acc >= p.min && line_hash(&data[pos..nl]) % p.divisor == 0) || acc >= p.max;
        if data[nl - 1] == b'\n' {
            line_no += 1;
        }
        pos = nl;
        if cut_here {
            emit(&mut out, start, nl, frag_line);
            start = nl;
            frag_line = line_no;
        }
    }
    if start < data.len() {
        emit(&mut out, start, data.len(), frag_line);
    }
    out
}

/// Heuristic text detection on a prefix: no NUL bytes and mostly valid UTF-8.
pub fn looks_like_text(prefix: &[u8]) -> bool {
    let p = &prefix[..prefix.len().min(8192)];
    if memchr::memchr(0, p).is_some() {
        return false;
    }
    match std::str::from_utf8(p) {
        Ok(_) => true,
        Err(e) => e.valid_up_to() + 4 >= p.len(), // truncated multibyte sequence at the end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed | 1;
        let mut s = Vec::new();
        let mut l = 0;
        while s.len() < n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            s.extend_from_slice(
                format!("line {l} value {} lorem ipsum {}\n", x % 1000, x % 7).as_bytes(),
            );
            l += 1;
        }
        s
    }

    #[test]
    fn covers_exactly_and_bounded() {
        for seed in 1..20 {
            let d = text(50_000, seed);
            let f = fragment(&d, FragParams::default());
            let mut pos = 0;
            for fr in &f {
                assert_eq!(fr.off, pos);
                assert!(fr.len as usize <= 2048);
                pos += fr.len as u64;
            }
            assert_eq!(pos, d.len() as u64);
        }
        let long = vec![b'a'; 10_000];
        let f = fragment(&long, FragParams::default());
        assert_eq!(f.iter().map(|x| x.len as usize).sum::<usize>(), 10_000);
        assert!(f.iter().all(|x| x.len <= 2048));
        assert!(fragment(b"", FragParams::default()).is_empty());
    }

    #[test]
    fn edits_are_local() {
        let a = text(100_000, 5);
        let mut b = a.clone();
        let ins = b"inserted line that shifts everything after it\n";
        let at = 50_000 + memchr::memchr(b'\n', &a[50_000..]).unwrap() + 1;
        b.splice(at..at, ins.iter().copied());
        let set = |d: &[u8]| -> std::collections::HashSet<Vec<u8>> {
            fragment(d, FragParams::default())
                .iter()
                .map(|f| d[f.off as usize..(f.off + f.len as u64) as usize].to_vec())
                .collect()
        };
        let (sa, sb) = (set(&a), set(&b));
        let changed = sb.difference(&sa).count();
        assert!(changed <= 3, "an insertion changed {changed} fragments");
    }

    #[test]
    fn line_numbers() {
        let d = b"a\nb\nc\n".repeat(400);
        let f = fragment(&d, FragParams::default());
        for fr in f {
            let before = d[..fr.off as usize].iter().filter(|&&c| c == b'\n').count() as u32;
            assert_eq!(fr.line, before + 1);
        }
    }
}
