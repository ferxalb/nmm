//! Deterministic top-k candidate selection (Phase 1.6, Workstream D).
//!
//! # Why
//! Tantivy's `TopDocs` orders equal scores by ascending `DocAddress` (segment ordinal, doc id),
//! and its pruning drops documents whose score is *at or below* the current threshold. Which of
//! several equal-score documents survive a limit therefore depends on how the documents happen to
//! be laid out in segments: on the number of indexing threads, on commit batching and on Tantivy's
//! background merges. Two indexes of the same documents could return different hit lists
//! (Phase 1.5 V5, risk R-20).
//!
//! # Order
//! Candidates are ordered by **score descending, then the fragment's 128-bit BLAKE3 hash
//! ascending**. A partition holds one document per distinct fragment hash, so the hash is a
//! stable logical identity, independent of document numbering, segment layout and build history.
//! The order is total, so "the first `limit` candidates" is one well-defined set.
//!
//! # Pruning
//! [`top`] keeps Block-Max WAND: it hands Tantivy a threshold slightly *below* the score of the
//! current `limit`-th candidate (relative slack 2^-12), so a document whose score equals the
//! boundary is always evaluated; only documents clearly below it are skipped. WAND sums per-term
//! contributions in a different order than the exhaustive union scorer (a 1-ULP difference on
//! 3-term queries was observed), so the kept candidates are rescored with the plain scorer before
//! the final canonical sort. Scores are thus the same whether or not pruning ran.
//! [`reference`] evaluates every matching document without pruning; it is the specification that
//! [`top`] is tested against.

use crate::side::NsSide;
use std::cmp::Ordering;
use tantivy::DocSet;
use tantivy::query::{Scorer, Weight};
use tantivy::{DocId, Score, Searcher};

/// One candidate: score, fragment number in its partition, fragment hash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cand {
    pub score: Score,
    pub fno: u32,
    pub hash: [u8; 16],
}

/// Canonical order: `Less` means `a` ranks before `b`.
pub(crate) fn canonical(a: &Cand, b: &Cand) -> Ordering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| a.hash.cmp(&b.hash))
        .then_with(|| a.fno.cmp(&b.fno))
}

/// Relative slack between the score a pruning (Block-Max WAND) evaluation computes and the
/// canonical score. WAND adds the per-term BM25 contributions in a data-dependent order, the
/// union scorer in clause order; with `n` positive terms the two f32 sums differ by at most
/// about `2·n·2^-24` relative (measured: 1 ULP on 3-term queries). `2^-12` covers queries of up to
/// ~1,000 terms while keeping the candidate superset small.
const SLACK: Score = 1.0 / 4096.0;

/// A pruning threshold strictly below `s` by the relative [`SLACK`], so that every document whose
/// canonical score could reach the boundary is still delivered by Tantivy's `score > threshold`.
fn below(s: Score) -> Score {
    s - s.abs() * SLACK - f32::MIN_POSITIVE
}

fn cand_of(
    side: &NsSide,
    col: &tantivy::columnar::Column<u64>,
    doc: DocId,
    score: Score,
) -> Option<Cand> {
    let fno = col.first(doc)? as u32;
    let hash = *side.frag_hash(fno)?;
    Some(Cand { score, fno, hash })
}

/// The `limit`-th largest of `v`'s path scores (`v.len() >= limit > 0`).
fn kth(v: &mut [(u32, DocId, Score)], limit: usize) -> Score {
    let (_, x, _) = v.select_nth_unstable_by(limit - 1, |a, b| b.2.total_cmp(&a.2));
    x.2
}

/// The first `limit` candidates in canonical order, with Block-Max WAND pruning.
///
/// 1. Pruned pass: keep every document whose pruning-path score is within [`SLACK`] of the
///    running `limit`-th score (a superset of the canonical top `limit`, ties included).
/// 2. Rescore the kept documents with the weight's plain scorer, the same evaluation the
///    [`reference`] collector uses, so scores do not depend on whether pruning was used.
/// 3. Sort canonically and truncate.
pub(crate) fn top(
    searcher: &Searcher,
    weight: &dyn Weight,
    side: &NsSide,
    limit: usize,
) -> tantivy::Result<Vec<Cand>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut keep: Vec<(u32, DocId, Score)> = Vec::new();
    let mut threshold = Score::NEG_INFINITY;
    let compact_at = 2 * limit + 256;
    for (ord, reader) in searcher.segment_readers().iter().enumerate() {
        let ord = ord as u32;
        let collect = |doc: DocId,
                       score: Score,
                       keep: &mut Vec<(u32, DocId, Score)>,
                       threshold: &mut Score| {
            if score < *threshold {
                return;
            }
            keep.push((ord, doc, score));
            if keep.len() >= compact_at {
                *threshold = below(kth(keep, limit));
                let t = *threshold;
                keep.retain(|c| c.2 >= t);
            }
        };
        match reader.alive_bitset() {
            // Deleted documents (NMM never deletes; kept for safety): no pruning.
            Some(alive) => weight.for_each(reader, &mut |doc, score| {
                if alive.is_alive(doc) {
                    collect(doc, score, &mut keep, &mut threshold);
                }
            })?,
            None => weight.for_each_pruning(threshold, reader, &mut |doc, score| {
                // The threshold rises only at compactions, from the kept set's `limit`-th score.
                collect(doc, score, &mut keep, &mut threshold);
                threshold
            })?,
        }
        if keep.len() >= limit {
            threshold = threshold.max(below(kth(&mut keep, limit)));
            let t = threshold;
            keep.retain(|c| c.2 >= t);
        }
    }
    // Rescore canonically, segment by segment, in ascending doc order.
    keep.sort_unstable_by_key(|c| (c.0, c.1));
    keep.dedup_by_key(|c| (c.0, c.1));
    let mut out = Vec::with_capacity(keep.len());
    let readers = searcher.segment_readers();
    let mut i = 0;
    while i < keep.len() {
        let ord = keep[i].0;
        let reader = &readers[ord as usize];
        let col = reader.fast_fields().u64("fno")?;
        let mut scorer = weight.scorer(reader, 1.0)?;
        while i < keep.len() && keep[i].0 == ord {
            let doc = keep[i].1;
            if scorer.doc() < doc {
                scorer.seek(doc);
            }
            if scorer.doc() == doc {
                if let Some(c) = cand_of(side, &col, doc, scorer.score()) {
                    out.push(c);
                }
            }
            i += 1;
        }
    }
    out.sort_by(canonical);
    out.truncate(limit);
    Ok(out)
}

/// Reference collector: every matching document, no pruning, canonical order, first `limit`.
pub(crate) fn reference(
    searcher: &Searcher,
    weight: &dyn Weight,
    side: &NsSide,
    limit: usize,
) -> tantivy::Result<Vec<Cand>> {
    let mut all = Vec::new();
    for reader in searcher.segment_readers() {
        let col = reader.fast_fields().u64("fno")?;
        let alive = reader.alive_bitset();
        weight.for_each(reader, &mut |doc, score| {
            if alive.is_none_or(|a| a.is_alive(doc)) {
                if let Some(c) = cand_of(side, &col, doc, score) {
                    all.push(c);
                }
            }
        })?;
    }
    all.sort_by(canonical);
    all.truncate(limit);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(score: f32, h: u8) -> Cand {
        Cand {
            score,
            fno: h as u32,
            hash: [h; 16],
        }
    }

    #[test]
    fn canonical_order_is_score_desc_then_hash_asc() {
        let mut v = vec![c(1.0, 3), c(2.0, 9), c(1.0, 1), c(2.0, 2)];
        v.sort_by(canonical);
        assert_eq!(
            v.iter().map(|x| x.fno).collect::<Vec<_>>(),
            vec![2, 9, 1, 3]
        );
    }

    #[test]
    fn pruning_threshold_is_strictly_below_the_boundary() {
        for s in [0.0f32, 1e-30, 0.5, 1.0, 7.25, 1e6] {
            assert!(below(s) < s, "{s}");
            assert!(s > below(s));
        }
    }
}
