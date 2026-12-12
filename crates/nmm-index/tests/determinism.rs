//! Phase 1.6 (Workstream D): deterministic top-k across independent index builds.
//!
//! The corpus is built from a small vocabulary, line by line, so that many distinct fragments
//! hold the same multiset of tokens and the same length: BM25 gives them exactly equal scores.
//! Three indexes of the same documents are built with different commit batching, update
//! granularity, segment layouts and thread counts. Their canonical hit lists must be identical,
//! and every canonical hit list must equal the unpruned reference collector's.

use nmm_core::store::{Store, StoreConfig};
use nmm_index::{Collector, Index, Query};

const WORDS: [&str; 10] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `(namespace, key, text)`: lines are permutations of a few words, so equal-score fragments
/// with distinct hashes are common.
fn corpus() -> Vec<(String, String, String)> {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut docs = Vec::new();
    for i in 0..240 {
        let ns = format!("n{}", i % 2);
        let mut text = String::new();
        for _ in 0..(3 + r.below(5)) {
            let mut line: Vec<&str> = (0..(4 + r.below(3))).map(|_| WORDS[r.below(5)]).collect();
            for j in (1..line.len()).rev() {
                line.swap(j, r.below(j + 1));
            }
            text.push_str(&line.join(" "));
            text.push_str(&format!(" item{}\n", r.below(30)));
        }
        docs.push((ns, format!("d{i:04}"), text));
    }
    docs
}

/// Commit `docs` in `batches` transactions, updating the index after every one when `incremental`.
fn build(
    docs: &[(String, String, String)],
    batches: usize,
    incremental: bool,
    threads: usize,
) -> (tempfile::TempDir, Store, Index) {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut ix = Index::open_or_create(&d.path().join("index")).unwrap();
    ix.threads = threads;
    let per = docs.len().div_ceil(batches);
    for chunk in docs.chunks(per) {
        let mut t = s.begin().unwrap();
        for (ns, key, text) in chunk {
            t.put_bytes(ns, key, text.as_bytes(), vec![]).unwrap();
        }
        t.commit().unwrap();
        if incremental {
            ix.update(&s).unwrap();
        }
    }
    ix.update(&s).unwrap();
    (d, s, ix)
}

type Row = (Option<String>, String, u64, u64, u32, String, u32);

fn run(ix: &Index, s: &Store, ns: &str, text: &str, k: usize, c: Collector) -> Vec<Row> {
    let mut q = Query::new(ns, text);
    q.k = k;
    q.fetch = false;
    q.collector = c;
    let r = ix.search(s, &q).unwrap();
    r.hits
        .into_iter()
        .map(|h| {
            (
                h.ns,
                h.key,
                h.version,
                h.offset,
                h.len,
                h.fragment,
                h.score.to_bits(),
            )
        })
        .collect()
}

fn queries() -> Vec<String> {
    let mut v: Vec<String> = WORDS[..6].iter().map(|w| w.to_string()).collect();
    for a in 0..5 {
        for b in (a + 1)..5 {
            v.push(format!("{} {}", WORDS[a], WORDS[b]));
        }
    }
    v.push("alpha bravo charlie".into());
    v.push("delta echo item3".into());
    v.push("item7".into());
    v
}

#[test]
fn canonical_hit_lists_are_identical_across_builds_and_equal_the_reference() {
    let docs = corpus();
    // A: one transaction, one update, one indexing thread (a single segment per partition).
    let (_da, sa, a) = build(&docs, 1, false, 1);
    // B: 37 transactions, an update after each (many segments, Tantivy merges), 4 threads.
    let (_db, sb, b) = build(&docs, 37, true, 4);
    // C: 9 transactions, one update at the end, 3 threads.
    let (_dc, sc, c) = build(&docs, 9, false, 3);
    let mut legacy_differs = 0;
    let mut checked = 0;
    for ns in ["n0", "n1", "n0,n1", "n1,n0"] {
        for text in queries() {
            for k in [1usize, 3, 5, 10, 20] {
                let ra = run(&a, &sa, ns, &text, k, Collector::Canonical);
                let rb = run(&b, &sb, ns, &text, k, Collector::Canonical);
                let rc = run(&c, &sc, ns, &text, k, Collector::Canonical);
                assert_eq!(ra, rb, "builds A and B differ: ns={ns} q={text:?} k={k}");
                assert_eq!(ra, rc, "builds A and C differ: ns={ns} q={text:?} k={k}");
                for (ix, s, r) in [(&a, &sa, &ra), (&b, &sb, &rb), (&c, &sc, &rc)] {
                    assert_eq!(
                        *r,
                        run(ix, s, ns, &text, k, Collector::Reference),
                        "canonical != reference: ns={ns} q={text:?} k={k}"
                    );
                }
                if run(&a, &sa, ns, &text, k, Collector::Legacy)
                    != run(&b, &sb, ns, &text, k, Collector::Legacy)
                {
                    legacy_differs += 1;
                }
                checked += 1;
            }
        }
    }
    // Namespace order in a cross-namespace query does not matter.
    for text in queries() {
        assert_eq!(
            run(&b, &sb, "n0,n1", &text, 10, Collector::Canonical),
            run(&b, &sb, "n1,n0", &text, 10, Collector::Canonical)
        );
    }
    // Evidence that the corpus exercises ties: the Phase 1.5 collector is layout-dependent here.
    eprintln!(
        "checked {checked} (ns, query, k) cases; legacy collector differed between builds A and B in {legacy_differs}"
    );
    assert!(
        legacy_differs > 0,
        "the corpus no longer produces equal-score ties at the boundary; strengthen it"
    );
}

#[test]
fn canonical_top_k_is_a_prefix_of_a_larger_k() {
    // A smaller k never selects a different set than the first k of a larger request: the order
    // is total, so the limit does not change which equal-score candidates win.
    let docs = corpus();
    let (_d, s, ix) = build(&docs, 13, true, 2);
    for text in queries() {
        let big = run(&ix, &s, "n0", &text, 40, Collector::Canonical);
        for k in [1usize, 2, 7, 16] {
            let small = run(&ix, &s, "n0", &text, k, Collector::Canonical);
            assert_eq!(
                small[..],
                big[..small.len().min(big.len())],
                "q={text:?} k={k}"
            );
        }
    }
}

#[test]
fn adversarial_all_ties_match_reference_without_quadratic_blowup() {
    // 2,500 distinct fragments with identical token multiset ("tie alpha bravo") and identical
    // length, split across multiple segments plus stale overwritten versions.
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut ix = Index::open_or_create(&d.path().join("index")).unwrap();
    ix.threads = 2;
    for batch in 0..5usize {
        let mut t = s.begin().unwrap();
        for j in 0..500usize {
            let i = batch * 500 + j;
            let body = format!("tie alpha bravo id{i:05}\n");
            t.put_bytes("t", &format!("k/{i:05}"), body.as_bytes(), vec![]).unwrap();
        }
        t.commit().unwrap();
        ix.update(&s).unwrap();
    }
    // Overwrite 200 keys so stale versions exist in the index alongside live ones.
    let mut t = s.begin().unwrap();
    for i in 0..200usize {
        let body = format!("updated omega delta id{i:05}\n");
        t.put_bytes("t", &format!("k/{i:05}"), body.as_bytes(), vec![]).unwrap();
    }
    t.commit().unwrap();
    ix.update(&s).unwrap();

    for qstr in ["tie", "tie alpha", "alpha bravo", "tie updated"] {
        for k in [1usize, 10, 50] {
            let got = run(&ix, &s, "t", qstr, k, Collector::Canonical);
            let want = run(&ix, &s, "t", qstr, k, Collector::Reference);
            assert_eq!(got, want, "q={qstr:?} k={k}");
            assert_eq!(got.len(), k, "expected {k} hits for q={qstr:?}");
        }
    }
}

#[test]
fn opt_in_max_hits_per_key_diversifies_deterministically() {
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    Store::init_local(d1.path(), StoreConfig::default()).unwrap();
    Store::init_local(d2.path(), StoreConfig::default()).unwrap();
    let s1 = Store::open_local_writer(d1.path()).unwrap();
    let s2 = Store::open_local_writer(d2.path()).unwrap();
    let mut ix1 = Index::open_or_create(&d1.path().join("index")).unwrap();
    let mut ix2 = Index::open_or_create(&d2.path().join("index")).unwrap();
    ix1.threads = 1;
    ix2.threads = 2;

    // One long document ("crowded") with many matching fragments, plus 5 other documents with 1 matching fragment each.
    let mut crowded = String::new();
    for i in 0..20 {
        crowded.push_str(&format!(
            "session crowded quartz nebula token{i} {}\n",
            "filler ".repeat(80)
        ));
    }
    let mut docs = vec![("crowded".to_string(), crowded)];
    for j in 0..5 {
        docs.push((
            format!("other_{j}"),
            format!("session other quartz nebula evidence_{j}\n"),
        ));
    }

    // Build 1: single batch. Build 2: per-doc commits + incremental updates.
    {
        let mut t = s1.begin().unwrap();
        for (k, body) in &docs {
            t.put_bytes("m", k, body.as_bytes(), vec![]).unwrap();
        }
        t.commit().unwrap();
        ix1.update(&s1).unwrap();
    }
    for (k, body) in &docs {
        let mut t = s2.begin().unwrap();
        t.put_bytes("m", k, body.as_bytes(), vec![]).unwrap();
        t.commit().unwrap();
        ix2.update(&s2).unwrap();
    }

    // Default (None): bit-identical across builds, returns multiple hits from "crowded".
    let mut q_def = Query::new("m", "quartz nebula");
    q_def.k = 6;
    let r1 = ix1.search(&s1, &q_def).unwrap();
    let r2 = ix2.search(&s2, &q_def).unwrap();
    assert_eq!(
        r1.hits.iter().map(|h| (&h.key, h.offset, h.score.to_bits())).collect::<Vec<_>>(),
        r2.hits.iter().map(|h| (&h.key, h.offset, h.score.to_bits())).collect::<Vec<_>>()
    );

    // Opt-in cap=1: at most 1 hit per key, captures all 6 distinct documents deterministically.
    let mut q_cap = Query::new("m", "quartz nebula");
    q_cap.k = 6;
    q_cap.max_hits_per_key = Some(1);
    let c1 = ix1.search(&s1, &q_cap).unwrap();
    let c2 = ix2.search(&s2, &q_cap).unwrap();
    assert_eq!(c1.hits.len(), 6);
    assert_eq!(
        c1.hits.iter().map(|h| (&h.key, h.offset, h.score.to_bits(), &h.text)).collect::<Vec<_>>(),
        c2.hits.iter().map(|h| (&h.key, h.offset, h.score.to_bits(), &h.text)).collect::<Vec<_>>()
    );
    let unique_keys: std::collections::HashSet<&str> = c1.hits.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(unique_keys.len(), 6, "cap=1 must return 6 distinct keys");
    // Verify exact byte-range citations on every hit.
    for h in &c1.hits {
        let o = s1.head("m", &h.key, nmm_core::store::Selector::Latest).unwrap();
        let raw = s1.read_range(&o, h.offset, h.len as u64).unwrap();
        assert_eq!(h.text.as_deref().unwrap().as_bytes(), raw.as_slice());
    }
}
