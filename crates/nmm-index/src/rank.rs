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
use std::collections::BinaryHeap;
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

/// Max-heap wrapper whose top (`peek()`) is the *worst* candidate in canonical order, so a
/// streaming top-`limit` pass keeps memory strictly O(`limit`).
#[derive(Clone, Copy, Debug)]
struct WorstFirst(Cand);

impl PartialEq for WorstFirst {
    fn eq(&self, other: &Self) -> bool {
        canonical(&self.0, &other.0) == Ordering::Equal
    }
}
impl Eq for WorstFirst {}

impl PartialOrd for WorstFirst {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for WorstFirst {
    fn cmp(&self, other: &Self) -> Ordering {
        canonical(&self.0, &other.0)
    }
}

/// Relative slack between the score a pruning (Block-Max WAND) evaluation computes and the
/// canonical score. WAND adds the per-term BM25 contributions in a data-dependent order, the
/// union scorer in clause order; with `n` positive terms the two f32 sums differ by at most
/// about `2·n·2^-24` relative (measured: 1 ULP on 3-term queries). `2^-12` covers queries of up to
/// ~1,000 terms while keeping the candidate superset small.
const SLACK: Score = 1.0 / 4096.0;

/// Minimum retained candidate cap before switching from pruned collection to the bounded-memory
/// exact streaming canonical pass. Large enough that normal queries never trigger fallback, small
/// enough that worst-case candidate memory stays bounded (~200–400 KiB) even with millions of
/// boundary-tied documents.
const FALLBACK_MIN_CAP: usize = 16_384;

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

/// Exact exhaustive pass with O(`limit`) memory: scores every matching alive document via the
/// plain scorer (identical to [`reference`]) and maintains a bounded canonical top-`limit` heap.
/// Used when boundary ties exceed the pruned collector's candidate cap.
fn streaming_canonical(
    searcher: &Searcher,
    weight: &dyn Weight,
    side: &NsSide,
    limit: usize,
) -> tantivy::Result<Vec<Cand>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut heap: BinaryHeap<WorstFirst> = BinaryHeap::with_capacity(limit + 1);
    for reader in searcher.segment_readers() {
        let col = reader.fast_fields().u64("fno")?;
        let alive = reader.alive_bitset();
        weight.for_each(reader, &mut |doc, score| {
            if !alive.is_none_or(|a| a.is_alive(doc)) {
                return;
            }
            if heap.len() == limit {
                // Fast reject before touching fast-field `fno` or `side.frag_hash`: strictly lower
                // score can never beat the current worst candidate regardless of fragment hash.
                let worst = heap.peek().unwrap().0;
                if score.total_cmp(&worst.score) == Ordering::Less {
                    return;
                }
                if let Some(c) = cand_of(side, &col, doc, score) {
                    if canonical(&c, &worst) == Ordering::Less {
                        heap.pop();
                        heap.push(WorstFirst(c));
                    }
                }
            } else if let Some(c) = cand_of(side, &col, doc, score) {
                heap.push(WorstFirst(c));
            }
        })?;
    }
    let mut out: Vec<Cand> = heap.into_iter().map(|w| w.0).collect();
    out.sort_by(canonical);
    Ok(out)
}

/// The first `limit` candidates in canonical order, with Block-Max WAND pruning.
///
/// 1. Pruned pass with adaptive compaction spacing (O(N) amortized work even under heavy ties)
///    and a bounded candidate cap (`max(8 * limit, FALLBACK_MIN_CAP)`). If boundary ties exceed
///    the cap, WAND exits immediately (`threshold = +inf`) and [`streaming_canonical`] computes
///    the exact canonical top `limit` in O(`limit`) memory.
/// 2. Rescore the kept documents with the weight's plain scorer, the same evaluation the
///    [`reference`] collector uses, so scores do not depend on whether pruning was used.
/// 3. Sort canonically and truncate.
pub(crate) fn top(
    searcher: &Searcher,
    weight: &dyn Weight,
    side: &NsSide,
    limit: usize,
) -> tantivy::Result<Vec<Cand>> {
    let max_keep = limit.saturating_mul(8).max(FALLBACK_MIN_CAP);
    top_with_cap(searcher, weight, side, limit, max_keep)
}

pub(crate) fn top_with_cap(
    searcher: &Searcher,
    weight: &dyn Weight,
    side: &NsSide,
    limit: usize,
    max_keep: usize,
) -> tantivy::Result<Vec<Cand>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let base_compact = limit.saturating_mul(2).saturating_add(256);
    let mut keep: Vec<(u32, DocId, Score)> = Vec::new();
    let mut threshold = Score::NEG_INFINITY;
    let mut next_compact = base_compact;
    let mut overflow = false;
    for (ord, reader) in searcher.segment_readers().iter().enumerate() {
        let ord = ord as u32;
        let collect = |doc: DocId,
                       score: Score,
                       keep: &mut Vec<(u32, DocId, Score)>,
                       threshold: &mut Score,
                       next_compact: &mut usize,
                       overflow: &mut bool| {
            if *overflow || score < *threshold {
                return;
            }
            keep.push((ord, doc, score));
            if keep.len() >= *next_compact {
                *threshold = (*threshold).max(below(kth(keep, limit)));
                let t = *threshold;
                keep.retain(|c| c.2 >= t);
                if keep.len() > max_keep {
                    *overflow = true;
                    *threshold = Score::INFINITY;
                    keep.clear();
                } else {
                    *next_compact = keep.len().saturating_mul(2).max(base_compact);
                }
            }
        };
        match reader.alive_bitset() {
            // Deleted documents (NMM never deletes; kept for safety): no pruning.
            Some(alive) => weight.for_each(reader, &mut |doc, score| {
                if alive.is_alive(doc) {
                    collect(doc, score, &mut keep, &mut threshold, &mut next_compact, &mut overflow);
                }
            })?,
            None => weight.for_each_pruning(threshold, reader, &mut |doc, score| {
                // The threshold rises monotonically at compactions, or jumps to +inf on overflow.
                collect(doc, score, &mut keep, &mut threshold, &mut next_compact, &mut overflow);
                threshold
            })?,
        }
        if overflow {
            break;
        }
        if keep.len() >= limit {
            threshold = threshold.max(below(kth(&mut keep, limit)));
            let t = threshold;
            keep.retain(|c| c.2 >= t);
            if keep.len() > max_keep {
                overflow = true;
                keep.clear();
                break;
            }
            next_compact = keep.len().saturating_mul(2).max(base_compact);
        }
    }
    if overflow {
        return streaming_canonical(searcher, weight, side, limit);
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

    #[test]
    fn top_with_cap_matches_reference_under_forced_fallback() {
        use tantivy::query::{EnableScoring, QueryParser};
        use tantivy::schema::{FAST, INDEXED, Schema, TEXT};
        use tantivy::{Index, ReloadPolicy, TantivyDocument};

        let mut sb = Schema::builder();
        let f_fno = sb.add_u64_field("fno", FAST | INDEXED);
        let f_body = sb.add_text_field("body", TEXT);
        let schema = sb.build();
        let idx = Index::create_in_ram(schema);
        let mut writer = idx.writer_with_num_threads(1, 16 << 20).unwrap();
        let mut side = NsSide::default();
        // Create 400 fragments across 4 committed segments with massive equal-score ties + varied scores.
        for seg in 0..4u32 {
            for j in 0..100u32 {
                let i = seg * 100 + j;
                let text = match i % 5 {
                    0 => format!("common common alpha u{i}"),
                    1 => format!("common alpha bravo u{i}"),
                    2 => format!("common bravo u{i}"),
                    3 => format!("common alpha u{i}"),
                    _ => format!("common u{i}"),
                };
                let h: [u8; 16] = blake3::hash(text.as_bytes()).as_bytes()[..16].try_into().unwrap();
                let fno = side.add_frag(h);
                let mut doc = TantivyDocument::default();
                doc.add_u64(f_fno, fno as u64);
                doc.add_text(f_body, &text);
                writer.add_document(doc).unwrap();
            }
            writer.commit().unwrap();
        }
        let reader = idx.reader_builder().reload_policy(ReloadPolicy::Manual).try_into().unwrap();
        let searcher = reader.searcher();
        let parser = QueryParser::for_index(&idx, vec![f_body]);

        for qstr in ["common", "alpha", "common alpha", "alpha bravo", "common alpha bravo"] {
            let q = parser.parse_query(qstr).unwrap();
            let w = q.weight(EnableScoring::enabled_from_searcher(&searcher)).unwrap();
            for limit in [1usize, 3, 10, 40, 150, 400] {
                let want = reference(&searcher, w.as_ref(), &side, limit).unwrap();
                for cap in [8usize, 16, 64, 512, FALLBACK_MIN_CAP] {
                    let got = top_with_cap(&searcher, w.as_ref(), &side, limit, cap).unwrap();
                    assert_eq!(got.len(), want.len(), "q={qstr:?} limit={limit} cap={cap}");
                    for (a, b) in got.iter().zip(&want) {
                        assert_eq!(
                            (a.fno, a.hash, a.score.to_bits()),
                            (b.fno, b.hash, b.score.to_bits()),
                            "q={qstr:?} limit={limit} cap={cap}"
                        );
                    }
                }
            }
        }
    }
}
