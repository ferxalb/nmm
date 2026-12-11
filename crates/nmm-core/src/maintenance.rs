//! Segment-run merging: the planning half (Phase 1.5, R-9). Pure and deterministic.
//!
//! # Why
//! Every manifest lists every live segment, and every commit adds at least one segment, which
//! carries the commit's catalog records. Manifest bytes per commit therefore grow linearly with
//! the number of commits, and cumulative manifest bytes quadratically. Phase 1.4 measured
//! 0.75–1.5 MB per manifest on the scale store, about 15 GB of superseded manifests in 18 minutes
//! of a 2 % write mix (AUDIT O4).
//!
//! # What
//! Bound the number of segments by merging **adjacent** runs of small segments into one
//! segment, in place. Adjacency is what keeps this format-neutral: catalog state is rebuilt by
//! applying segments in manifest order, so a merged segment that holds its members' frames and
//! their records in the same order, at the same position, yields the same catalog. Records whose
//! sequence number came from their segment get it written explicitly (`orig_seq`, readable since
//! Phase 1.1), so nothing depends on the merged segment's own sequence number.
//!
//! # Policy (size-tiered)
//! - A segment is *small* if its size is below `small_bytes`. Larger segments are never merged.
//! - A small segment's tier is `floor(log_fanout(bytes))`. A maximal run of at least `fanout`
//!   adjacent small segments **of the same tier** is merged. The output's tier is higher, so a
//!   byte is rewritten at most once per tier: about `log_fanout(small_bytes / commit_bytes)`
//!   times in all (4 for 4 KiB commits, `small_bytes` = 8 MiB and fanout 8).
//! - Backstop: if more than `max_small` small segments remain after that, the oldest adjacent
//!   small segments are merged regardless of tier until at most `max_small` remain (or no two
//!   adjacent small segments are left). This makes the segment count, and so the manifest size,
//!   bounded by `max_small` plus the number of large segments plus the number of runs that large
//!   segments separate.
//! - An output never exceeds `target` bytes of input; longer runs become several outputs.
//! - At most `max_input_bytes` of input are planned per call (bounded work per maintenance
//!   step); at least one group is always allowed so that progress is guaranteed.

use std::ops::Range;

/// Options for [`plan`] and `Store::merge_segments`.
#[derive(Clone, Debug)]
pub struct MergeOptions {
    /// Segments smaller than this are merge candidates.
    pub small_bytes: u64,
    /// Tier width and the minimum run length for a tiered merge (≥ 2).
    pub fanout: usize,
    /// Backstop: the most small segments allowed to remain after a plan.
    pub max_small: usize,
    /// Input bytes planned per call, at most (one group always allowed).
    pub max_input_bytes: u64,
    pub dry_run: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        MergeOptions {
            small_bytes: 8 << 20,
            fanout: 8,
            max_small: 256,
            max_input_bytes: 256 << 20,
            dry_run: false,
        }
    }
}

fn tier(bytes: u64, fanout: usize) -> u32 {
    let f = fanout.max(2) as f64;
    if bytes <= 1 {
        return 0;
    }
    ((bytes as f64).ln() / f.ln()).floor() as u32
}

/// Split `range` (all small) into consecutive groups of ≥ 2 members whose total input is
/// ≤ `target` (a group may exceed it only if its first two members do).
fn split(sizes: &[u64], range: Range<usize>, target: u64, out: &mut Vec<Range<usize>>) {
    let mut start = range.start;
    let mut acc = 0u64;
    for i in range.clone() {
        if i > start && acc.saturating_add(sizes[i]) > target && i - start >= 2 {
            out.push(start..i);
            start = i;
            acc = 0;
        }
        acc = acc.saturating_add(sizes[i]);
    }
    if range.end - start >= 2 {
        out.push(start..range.end);
    }
}

/// Plan which adjacent ranges of `sizes` (segment bytes, in manifest order) to merge. Returned
/// ranges are disjoint, sorted and each holds ≥ 2 segments.
pub fn plan(sizes: &[u64], o: &MergeOptions, target: u64) -> Vec<Range<usize>> {
    let n = sizes.len();
    let fanout = o.fanout.max(2);
    let small = |i: usize| sizes[i] < o.small_bytes;
    let mut groups: Vec<Range<usize>> = Vec::new();
    // 1. tiered: runs of ≥ fanout adjacent small segments of one tier
    let mut i = 0;
    while i < n {
        if !small(i) {
            i += 1;
            continue;
        }
        let t = tier(sizes[i], fanout);
        let mut j = i;
        while j < n && small(j) && tier(sizes[j], fanout) == t {
            j += 1;
        }
        if j - i >= fanout {
            split(sizes, i..j, target, &mut groups);
        }
        i = j;
    }
    // 2. backstop on the number of small segments left
    let merged_away: usize = groups.iter().map(|g| g.len() - 1).sum();
    let small_total = (0..n).filter(|&i| small(i)).count();
    let mut excess = (small_total - merged_away).saturating_sub(o.max_small);
    if excess > 0 {
        let taken = |k: usize, gs: &[Range<usize>]| gs.iter().any(|g| g.contains(&k));
        let mut extra = Vec::new();
        let mut i = 0;
        while i < n && excess > 0 {
            if !small(i) || taken(i, &groups) {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < n && small(j) && !taken(j, &groups) {
                j += 1;
            }
            if j - i >= 2 {
                // merge just enough of this run's oldest members to remove `excess` segments
                let want = (excess + 1).min(j - i);
                let mut gs = Vec::new();
                split(sizes, i..i + want, u64::MAX, &mut gs);
                for g in gs {
                    excess = excess.saturating_sub(g.len() - 1);
                    extra.push(g);
                }
            }
            i = j;
        }
        groups.extend(extra);
        groups.sort_by_key(|g| g.start);
    }
    // 3. bounded work per call, oldest first; always at least one group
    let mut out = Vec::new();
    let mut budget = 0u64;
    for g in groups {
        let b: u64 = sizes[g.clone()].iter().sum();
        if !out.is_empty() && budget.saturating_add(b) > o.max_input_bytes {
            break;
        }
        budget = budget.saturating_add(b);
        out.push(g);
    }
    out
}

/// Number of segments after applying `groups` to `n` segments.
pub fn after(n: usize, groups: &[Range<usize>]) -> usize {
    n - groups.iter().map(|g| g.len() - 1).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(small: u64, fanout: usize, max_small: usize) -> MergeOptions {
        MergeOptions {
            small_bytes: small,
            fanout,
            max_small,
            max_input_bytes: u64::MAX,
            dry_run: false,
        }
    }

    fn check_wellformed(sizes: &[u64], g: &[Range<usize>], small: u64) {
        let mut last = 0;
        for r in g {
            assert!(r.len() >= 2, "{g:?}");
            assert!(r.start >= last, "sorted and disjoint: {g:?}");
            last = r.end;
            assert!(
                sizes[r.clone()].iter().all(|&b| b < small),
                "only small segments are merged"
            );
        }
    }

    #[test]
    fn large_segments_are_never_merged_and_runs_must_reach_fanout() {
        let sizes = [100u64, 100, 100, 1 << 30, 100, 100, 100, 100];
        let g = plan(&sizes, &o(1 << 20, 4, 1000), 64 << 20);
        assert_eq!(g, vec![4..8]);
    }

    #[test]
    fn appending_commits_behaves_like_a_counter_with_bounded_rewrites() {
        // Simulate a writer appending 4 KiB commits and merging after each one.
        let opts = o(8 << 20, 8, 256);
        let mut segs: Vec<(u64, u32)> = Vec::new(); // (bytes, times this byte range was rewritten)
        let mut max_rewrites = 0;
        let mut max_segments = 0;
        for _ in 0..20_000 {
            segs.push((4096, 0));
            let sizes: Vec<u64> = segs.iter().map(|s| s.0).collect();
            let g = plan(&sizes, &opts, 64 << 20);
            check_wellformed(&sizes, &g, opts.small_bytes);
            for r in g.iter().rev() {
                let b: u64 = segs[r.clone()].iter().map(|s| s.0).sum();
                let w = segs[r.clone()].iter().map(|s| s.1).max().unwrap() + 1;
                max_rewrites = max_rewrites.max(w);
                segs.splice(r.clone(), [(b, w)]);
            }
            max_segments = max_segments.max(segs.len());
        }
        // 20,000 commits, 80 MB in all: a handful of segments, each byte rewritten a few times.
        assert!(max_segments <= 8 * 5, "segments {max_segments}");
        assert!(max_rewrites <= 5, "rewrites {max_rewrites}");
    }

    #[test]
    fn backstop_bounds_the_number_of_small_segments_in_any_layout() {
        // Alternating tiers never form a same-tier run of `fanout`; the backstop still bounds them.
        let mut sizes = Vec::new();
        for i in 0..1000u64 {
            sizes.push(if i % 2 == 0 { 100 } else { 10_000 });
        }
        let opts = o(1 << 20, 8, 32);
        let g = plan(&sizes, &opts, 64 << 20);
        check_wellformed(&sizes, &g, opts.small_bytes);
        assert!(after(sizes.len(), &g) <= 32, "{}", after(sizes.len(), &g));
    }

    #[test]
    fn outputs_respect_the_target_and_work_is_bounded_per_call() {
        let sizes = vec![1000u64; 100];
        let g = plan(&sizes, &o(10_000, 2, 1000), 5000);
        check_wellformed(&sizes, &g, 10_000);
        assert!(
            g.iter()
                .all(|r| sizes[r.clone()].iter().sum::<u64>() <= 5000)
        );
        let mut lim = o(10_000, 2, 1000);
        lim.max_input_bytes = 12_000;
        let g = plan(&sizes, &lim, 5000);
        assert!(
            g.iter()
                .map(|r| sizes[r.clone()].iter().sum::<u64>())
                .sum::<u64>()
                <= 12_000
        );
        assert!(!g.is_empty());
    }

    #[test]
    fn plan_is_deterministic() {
        let sizes: Vec<u64> = (0..500u64).map(|i| (i * 7919) % 50_000 + 1).collect();
        let opts = o(40_000, 4, 16);
        assert_eq!(plan(&sizes, &opts, 1 << 20), plan(&sizes, &opts, 1 << 20));
    }
}
