//! Phase 1.4 P0-A/P0-B: checkpoint lifecycle, multi-instance safety, fault injection at index
//! commit and checkpoint boundaries, and byte-budget admission.
//!
//! The regression tests for defects of `4355268` (Phase 1.3) are in `regressions_p14.rs`. They
//! use only the APIs of that commit, so `bench/p14/baseline_regressions.sh` can run them there.

use nmm_core::fault::{self, Action, Rule};
use nmm_core::store::{Store, StoreConfig};
use nmm_index::{Index, Query};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn doc(topic: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("fn handler_{i}() {{ log(\"{topic} request {i} processed with token t{}\"); }}\n", i * 7919 % 10007));
    }
    s
}

fn store_with(d: &Path, rounds: usize, files: usize) -> Store {
    Store::init_local(d, StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d).unwrap();
    for r in 0..rounds {
        let mut t = s.begin().unwrap();
        for f in 0..files {
            let topic = if f % 2 == 0 { "alpha" } else { "beta" };
            t.put_bytes("a", &format!("f{f}.log"), doc(&format!("{topic} r{r}"), 300 + 7 * f).as_bytes(), vec![]).unwrap();
        }
        t.put_bytes("b", "small.log", doc(&format!("gamma r{r}"), 20).as_bytes(), vec![]).unwrap();
        t.commit().unwrap();
    }
    s
}

fn hits(ix: &Index, s: &Store, ns: &str, q: &str) -> Vec<(String, u64, u64, u32)> {
    let mut qq = Query::new(ns, q);
    qq.k = 20;
    qq.fetch = false;
    ix.search(s, &qq).unwrap().hits.into_iter().map(|h| (h.key, h.version, h.offset, h.also_in)).collect()
}

const QUERIES: [&str; 5] = ["alpha request", "beta processed token", "handler_17", "gamma r1", "t421 request"];

fn all_hits(ix: &Index, s: &Store) -> Vec<Vec<(String, u64, u64, u32)>> {
    QUERIES.iter().flat_map(|q| [hits(ix, s, "a", q), hits(ix, s, "b", q)]).collect()
}

type Canon = (Vec<(i64, String, u64, u64, u32)>, usize);

/// Results in a form that two *different builds* of the same content must agree on. Tantivy
/// orders equal scores by segment and document id, and the segment layout depends on how its
/// indexing threads were scheduled (I-R1). So two builds agree exactly on the hits scored
/// above the k-th score, and only on the *number* of hits at the k-th score. Below k results
/// there is no cut-off and every hit must match. Comparisons of one index with itself, for
/// example after a reopen, stay exact (`all_hits`).
fn canonical(ix: &Index, s: &Store) -> Vec<Canon> {
    QUERIES
        .iter()
        .flat_map(|q| ["a", "b"].map(|ns| {
            let mut qq = Query::new(ns, q);
            qq.k = 20;
            qq.fetch = false;
            let hs: Vec<_> = ix
                .search(s, &qq)
                .unwrap()
                .hits
                .into_iter()
                .map(|h| ((h.score as f64 * 1e4).round() as i64, h.key, h.version, h.offset, h.also_in))
                .collect();
            let cut = if hs.len() == qq.k { hs.last().map(|h| h.0) } else { None };
            let mut above: Vec<_> = hs.iter().filter(|h| cut.is_none_or(|c| h.0 > c)).cloned().collect();
            above.sort_by(|x, y| y.0.cmp(&x.0).then_with(|| (&x.1, x.2, x.3, x.4).cmp(&(&y.1, y.2, y.3, y.4))));
            (above, hs.len() - hs.iter().filter(|h| cut.is_none_or(|c| h.0 > c)).count())
        }))
        .collect()
}

fn ckpt_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("frags.") && (n.ends_with(".ckpt") || n.ends_with(".tmp"))))
        .collect();
    v.sort();
    v
}

/// A4: a corrupt generation costs at most one full replay in a writer. The writer deletes the
/// rejected file and publishes a fresh generation, and the next open uses it.
#[test]
fn corrupt_generation_costs_one_full_replay_then_is_replaced() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 3, 10);
    let ixd = d.path().join("index");
    let mut ix = Index::open_or_create(&ixd).unwrap();
    ix.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 };
    ix.update(&s).unwrap();
    let want = all_hits(&ix, &s);
    drop(ix);
    let ns = ixd.join("ns/a");
    let gens = ckpt_files(&ns);
    assert_eq!(gens.len(), 1, "{gens:?}");
    let mut b = std::fs::read(&gens[0]).unwrap();
    b[30] ^= 0x5a; // header count field: rejected by the header checksum
    let _ = std::fs::remove_file(&gens[0]);
    std::fs::write(&gens[0], &b).unwrap();

    let mut ix = Index::open_or_create(&ixd).unwrap();
    ix.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 };
    assert_eq!(all_hits(&ix, &s), want);
    let st = ix.cache_stats();
    assert_eq!(st.rejected_checkpoints, 1);
    let log_len = std::fs::metadata(ns.join("frags.log")).unwrap().len();
    assert!(st.replayed_log_bytes >= log_len, "the rejected checkpoint should force one full replay");
    let gens2 = ckpt_files(&ns);
    assert_eq!(gens2.len(), 1);
    assert_ne!(gens2, gens, "the corrupt generation must be replaced");
    drop(ix);
    let ix = Index::open_or_create(&ixd).unwrap();
    assert_eq!(all_hits(&ix, &s), want);
    let st = ix.cache_stats();
    assert_eq!((st.rejected_checkpoints, st.checkpoint_opens), (0, 2));
    assert_eq!(st.replayed_log_bytes, 0);
}

/// A3: an error at any checkpoint publication step never fails the update and never changes
/// results. No temporary file survives the next writer open. Points: create, before fsync,
/// before rename, and after rename (published, but the writer does not know it).
#[test]
fn checkpoint_publication_faults_never_harm_the_log_or_results() {
    for point in ["index.ckpt.create", "index.ckpt.before_sync", "index.ckpt.before_rename", "index.ckpt.after_rename"] {
        for action in [Action::NoSpace, Action::Eio] {
            let d = tempfile::tempdir().unwrap();
            let s = store_with(d.path(), 2, 8);
            let ixd = d.path().join("index");
            let mut ix = Index::open_or_create(&ixd).unwrap();
            ix.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 };
            fault::scoped(vec![Rule { point: point.into(), nth: 1, action }], || {
                ix.update(&s).expect("a checkpoint failure must not fail the update");
                // reached once per checkpointed partition ("a" and "b"); only the first fails
                assert!(fault::scoped_hits()[point] >= 1, "{point} not reached");
            });
            let want = all_hits(&ix, &s);
            drop(ix);
            let ix = Index::open_or_create(&ixd).unwrap();
            assert_eq!(all_hits(&ix, &s), want, "{point}/{action:?}: results changed after reopen");
            assert!(ix.verify_checkpoints().unwrap().is_empty());
            let left: Vec<_> = ckpt_files(&ixd.join("ns/a")).into_iter().filter(|p| p.extension().is_some_and(|e| e == "tmp")).collect();
            assert!(left.is_empty(), "{point}/{action:?}: leftovers {left:?}");
        }
    }
}

/// I-L2 and E1 extended to every durability boundary of an index update: an error before or
/// after the side-log fsync, or after the Tantivy commit, fails the update. A retry then
/// converges to the same results as an index that never saw a fault. Occurrences are not
/// duplicated, and the partition reopens.
#[test]
fn index_update_faults_at_every_boundary_converge_on_retry() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 2, 8);
    let refd = tempfile::tempdir().unwrap();
    let reference = Index::open_or_create(refd.path()).unwrap();
    reference.update(&s).unwrap();
    let want = canonical(&reference, &s);
    let want_occ = reference.occurrences();
    for point in ["index.update.before_log_sync", "index.update.after_log_sync", "index.update.after_commit"] {
        let ixd = d.path().join(format!("index-{point}"));
        let ix = Index::open_or_create(&ixd).unwrap();
        fault::scoped(vec![Rule { point: point.into(), nth: 1, action: Action::Eio }], || {
            assert!(ix.update(&s).is_err(), "{point}: injected fault was not reported");
        });
        ix.update(&s).unwrap();
        assert_eq!(canonical(&ix, &s), want, "{point}: retry diverged");
        let exact = all_hits(&ix, &s);
        assert_eq!(ix.occurrences(), want_occ, "{point}: duplicated occurrences");
        drop(ix);
        let ix = Index::open_or_create(&ixd).unwrap();
        assert_eq!(all_hits(&ix, &s), exact, "{point}: reopen diverged");
    }
}

/// I-C1, I-G1 and I-IX2 under concurrency. The test runs these at the same time:
/// - writer updates that publish and GC checkpoint generations on every update;
/// - readers on a 1-partition cache, so they constantly evict and reopen;
/// - a second, read-only instance, standing in for another process mapping the same files.
///
/// Every search succeeds. The final results equal a fresh index.
#[test]
fn concurrent_publication_eviction_and_foreign_readers_are_safe() {
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(store_with(d.path(), 1, 8));
    let ixd = d.path().join("index");
    let mut w = Index::open_or_create(&ixd).unwrap();
    w.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 };
    w.update(&s).unwrap();
    let w = Arc::new(w);
    w.set_max_open_ns(1);
    let foreign = Arc::new(Index::open_or_create(&ixd).unwrap());
    assert!(foreign.is_read_only() && !w.is_read_only());
    foreign.set_max_open_ns(1);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut ths = Vec::new();
    for t in 0..4 {
        let (ix, s, stop) = (if t % 2 == 0 { w.clone() } else { foreign.clone() }, s.clone(), stop.clone());
        ths.push(std::thread::spawn(move || {
            let mut n = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                for q in QUERIES {
                    for ns in ["a", "b"] {
                        let mut qq = Query::new(ns, q);
                        qq.fetch = true;
                        ix.search(&s, &qq).expect("search failed during concurrent publication");
                        n += 1;
                    }
                }
            }
            n
        }));
    }
    for r in 1..6 {
        let mut t = s.begin().unwrap();
        for f in 0..8 {
            t.put_bytes("a", &format!("f{f}.log"), doc(&format!("delta r{r}"), 200 + f).as_bytes(), vec![]).unwrap();
        }
        t.put_bytes("b", "small.log", doc(&format!("gamma r{r}"), 20).as_bytes(), vec![]).unwrap();
        t.commit().unwrap();
        w.update(&s).unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let total: u64 = ths.into_iter().map(|t| t.join().unwrap()).sum();
    assert!(total > 0);
    // Exact equality with an independent instance over the same directory (same Tantivy segment
    // history, so the same tie order) ...
    let reopened = Index::open_or_create(&ixd).unwrap();
    assert_eq!(all_hits(&w, &s), all_hits(&reopened, &s));
    // ... and set equality with an index built in one update. Equal-score ties are ordered by
    // Tantivy document order, which depends on the update history (I-R1).
    let fresh_d = tempfile::tempdir().unwrap();
    let fresh = Index::open_or_create(fresh_d.path()).unwrap();
    fresh.update(&s).unwrap();
    assert_eq!(canonical(&w, &s), canonical(&fresh, &s));
    drop((foreign, reopened));
    let gens: Vec<_> = ckpt_files(&ixd.join("ns/a"));
    assert_eq!(gens.len(), 1, "superseded generations were not collected: {gens:?}");
}

/// B1: the cache byte budget is strict. A partition that cannot fit is refused with
/// `Error::Busy`, not admitted over budget. Releasing pinned holders makes room. Charged bytes
/// never exceed the limit.
#[test]
fn cache_byte_budget_rejects_instead_of_exceeding_and_recovers() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 3, 10);
    let ixd = d.path().join("index");
    {
        let mut ix = Index::open_or_create(&ixd).unwrap();
        ix.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 };
        ix.update(&s).unwrap();
    }
    // measure each partition's charge with an unconstrained budget
    let probe = Index::open_or_create(&ixd).unwrap();
    let _ = hits(&probe, &s, "a", "alpha");
    let a = probe.cache_stats().cached_charge_bytes;
    let _ = hits(&probe, &s, "b", "gamma");
    let b = probe.cache_stats().cached_charge_bytes - a;
    drop(probe);
    assert!(a > b && b > 0, "a={a} b={b}");

    // room for "a" or "b" but not both: alternating forces eviction, never an overcommit
    let ix = Index::open_with(&ixd, nmm_index::IndexOptions { cache_bytes: Some(a + b / 2), ..Default::default() }).unwrap();
    for q in QUERIES {
        let _ = hits(&ix, &s, "a", q);
        let _ = hits(&ix, &s, "b", q);
        let st = ix.cache_stats();
        assert!(st.cache_budget.used <= st.cache_budget.limit);
    }
    assert!(ix.cache_stats().evictions > 0);
    assert!(ix.cache_stats().cache_budget.peak <= a + b / 2);

    // a budget smaller than "a" alone: "a" is refused, "b" still works
    let ix = Index::open_with(&ixd, nmm_index::IndexOptions { cache_bytes: Some(b + 1024), ..Default::default() }).unwrap();
    let _ = hits(&ix, &s, "b", "gamma");
    let r = ix.search(&s, &Query::new("a", "alpha"));
    assert!(matches!(r, Err(nmm_index::Error::Busy(_))), "over-budget open must be refused, got {:?}", r.map(|r| r.hits.len()));
    assert_eq!(ix.cache_stats().rejected_opens, 1);
    assert!(ix.cache_stats().cache_budget.peak <= b + 1024);
}
