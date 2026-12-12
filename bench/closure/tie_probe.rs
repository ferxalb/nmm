//! Isolate rank::top's in-segment compaction on equal positive scores.
//! Excludes Tantivy, segment finalization, canonical rescoring and sorting.
use std::time::Instant;

fn probe(n: u32, adaptive: bool) -> (usize, u64) {
    let mut keep = Vec::new();
    let limit = 40;
    let initial = 2 * limit + 256;
    let mut next = initial;
    let mut calls = 0;
    let mut visited = 0;
    for doc in 0..n {
        keep.push((0u32, doc, std::hint::black_box(1.0f32)));
        if keep.len() >= next {
            calls += 1;
            visited += keep.len() as u64;
            let (_, x, _) = keep.select_nth_unstable_by(limit - 1, |a, b| b.2.total_cmp(&a.2));
            let threshold = x.2 - x.2.abs() / 4096.0 - f32::MIN_POSITIVE;
            keep.retain(|c| c.2 >= threshold);
            if adaptive {
                next = keep.len() + initial.max(keep.len() / 2);
            }
        }
    }
    assert_eq!(keep.len(), n as usize);
    (calls, visited)
}

fn main() {
    for n in [10_000, 20_000, 40_000] {
        for adaptive in [false, true] {
            let mut times = [0; 5];
            let mut counts = (0, 0);
            for t in &mut times {
                let start = Instant::now();
                counts = probe(n, adaptive);
                *t = start.elapsed().as_micros();
            }
            times.sort();
            println!("{n} adaptive={adaptive} {counts:?} median_us={}", times[2]);
        }
    }
}
