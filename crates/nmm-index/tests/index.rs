use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_index::{Index, Query};
use std::sync::Arc;

fn doc(topic: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("fn handler_{i}() {{ log(\"{topic} request {i} processed\"); }}\n"));
    }
    s
}

#[test]
fn search_versions_dedup_budget_exact_and_recovery() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let base = doc("billing", 400);
    let mut t = s.begin().unwrap();
    t.put_bytes("code", "src/billing.rs", base.as_bytes(), vec![]).unwrap();
    t.put_bytes("code", "src/auth.rs", doc("authentication", 300).as_bytes(), vec![]).unwrap();
    t.put_bytes("code", "img.bin", &[0u8, 1, 2, 3, 0, 0, 9], vec![]).unwrap();
    t.put_bytes("other", "x.txt", b"billing in another namespace\n", vec![]).unwrap();
    t.commit().unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    let u = ix.update(&s).unwrap();
    assert_eq!(u.skipped_binary, 1);
    assert_eq!(u.namespaces_updated, 2);
    let r = ix.search(&s, &Query::new("code", "billing request")).unwrap();
    assert!(!r.hits.is_empty() && !r.stale);
    assert!(r.hits.iter().all(|h| h.key == "src/billing.rs"));
    // The delivered text is exactly the referenced byte range of the stored object.
    let h = &r.hits[0];
    let all = s.get_bytes("code", &h.key, Selector::Version(h.version)).unwrap();
    assert_eq!(h.text.as_deref().unwrap().as_bytes(), &all[h.offset as usize..h.offset as usize + h.len as usize]);

    // New version with a small edit: only changed fragments are new; old version stays searchable as-of.
    let frags_before = ix.fragments();
    let edited = base.replace("billing request 200 processed", "billing request 200 REFUNDED zebra");
    let mut t = s.begin().unwrap();
    let c1 = s.seq();
    t.put_bytes("code", "src/billing.rs", edited.as_bytes(), vec![]).unwrap();
    t.commit().unwrap();
    let r = ix.search(&s, &Query::new("code", "zebra")).unwrap();
    assert!(r.stale && r.hits.is_empty(), "index is stale until updated, and says so");
    let u2 = ix.update(&s).unwrap();
    assert_eq!(u2.namespaces_updated, 1, "only modified namespace is updated");
    let new_frags = ix.fragments() - frags_before;
    assert!(new_frags <= 3, "edit added {new_frags} fragments");
    assert_eq!(ix.search(&s, &Query::new("code", "zebra")).unwrap().hits.len(), 1);
    let mut q = Query::new("code", "zebra");
    q.sel = Selector::AsOfSeq(c1);
    assert!(ix.search(&s, &q).unwrap().hits.is_empty(), "as-of an older snapshot the term did not exist");

    // Exact mode: requires the literal; budget caps delivered bytes.
    let mut q = Query::new("code", "request 200 REFUNDED");
    q.exact = true;
    let r = ix.search(&s, &q).unwrap();
    assert_eq!(r.hits.len(), 1);
    assert!(r.hits[0].text.as_ref().unwrap().contains("request 200 REFUNDED"));
    let mut q = Query::new("code", "billing");
    q.k = 100;
    q.budget_bytes = 3000;
    let r = ix.search(&s, &q).unwrap();
    assert!(r.delivered_bytes <= 3000 && !r.hits.is_empty());

    // Interrupted update: append garbage to the per-namespace side log; reopen truncates to committed length.
    drop(ix);
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(d.path().join("index/ns/code/frags.log")).unwrap().write_all(&[9, 9, 9]).unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    assert_eq!(ix.search(&s, &Query::new("code", "zebra")).unwrap().hits.len(), 1);

    // Rebuild from scratch gives the same answer (index is derived state).
    drop(ix);
    std::fs::remove_dir_all(d.path().join("index")).unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    ix.update(&s).unwrap();
    assert_eq!(ix.search(&s, &Query::new("code", "zebra")).unwrap().hits.len(), 1);
}

#[test]
fn per_namespace_lru_cache_lazy_loading_and_concurrent_readers() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Arc::new(Store::open_local_writer(d.path()).unwrap());
    {
        let mut t = s.begin().unwrap();
        for i in 0..8 {
            let ns = format!("ns-{i}");
            t.put_bytes(&ns, "doc.txt", doc(&format!("topic{i}"), 60).as_bytes(), vec![]).unwrap();
        }
        t.commit().unwrap();
    }
    let ix = Arc::new(Index::open_or_create(&d.path().join("index")).unwrap());
    ix.set_max_open_ns(3);
    ix.update(&s).unwrap();
    assert!(ix.cache_stats().open_partitions <= 3);
    assert!(ix.cache_stats().evictions >= 5);

    // Reopen fresh: 0 partitions loaded lazily until queried!
    drop(ix);
    let ix = Arc::new(Index::open_or_create(&d.path().join("index")).unwrap());
    ix.set_max_open_ns(3);
    assert_eq!(ix.cache_stats().open_partitions, 0, "partitions must load lazily");
    assert!(ix.fragments() > 0, "global stats available from meta.json without loading partitions");

    // 16 concurrent reader threads hitting all 8 namespaces under cache eviction + concurrent writer.
    let mut handles = Vec::new();
    for tid in 0..16 {
        let s = s.clone();
        let ix = ix.clone();
        handles.push(std::thread::spawn(move || {
            for step in 0..20 {
                let ns_id = (tid + step) % 8;
                let ns = format!("ns-{ns_id}");
                let r = ix.search(&s, &Query::new(&ns, &format!("topic{ns_id}"))).unwrap();
                assert!(!r.hits.is_empty(), "ns {ns} should match its own topic");
                // Strict namespace isolation: topic from another namespace must not match.
                let other = (ns_id + 1) % 8;
                let r2 = ix.search(&s, &Query::new(&ns, &format!("topic{other}"))).unwrap();
                assert!(r2.hits.is_empty(), "cross-namespace leak in {ns}");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let cs = ix.cache_stats();
    assert!(cs.open_partitions <= 3, "cache bound violated: {cs:?}");
    assert!(cs.evictions > 0, "expected LRU evictions under bounded cache");
}

/// Phase 1.2: cross-namespace search implements global BM25 over the union of the namespaces'
/// fragments. Reference: one namespace `all` holding exactly the union (content is namespace-
/// specific so per-namespace fragment dedup equals dedup in `all`). Scores must match the
/// reference, hits must come out in non-increasing score order, and the hit set must equal the
/// reference's wherever the top-k boundary is not a tie.
#[test]
fn cross_namespace_search_is_global_bm25_over_the_union() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut x = 0x2545F4914F6CDD1Du64;
    let vocab = ["parser", "token", "budget", "agent", "memory", "segment", "manifest", "replay", "fsync", "zstd", "frame", "lease", "fence",
        "compaction", "snapshot", "rollout", "tool", "patch", "error", "trace"];
    let mut t = s.begin().unwrap();
    for (ni, ns) in ["alpha", "beta", "gamma"].iter().enumerate() {
        // namespace sizes differ a lot, so per-namespace IDF differs from global IDF
        for f in 0..[3usize, 12, 30][ni] {
            let mut doc = String::new();
            for l in 0..120 {
                let mut line = format!("{ns}{f} line{l}:");
                for _ in 0..8 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    // skew term frequencies per namespace
                    let w = vocab[((x % 1000) as usize * (ni + 1)) % vocab.len()];
                    line.push(' ');
                    line.push_str(w);
                }
                doc.push_str(&line);
                doc.push('\n');
            }
            let key = format!("f{f}.txt");
            t.put_bytes(ns, &key, doc.as_bytes(), vec![]).unwrap();
            t.put_bytes("all", &format!("{ns}/{key}"), doc.as_bytes(), vec![]).unwrap();
        }
    }
    t.commit().unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    ix.update(&s).unwrap();
    let mut checked = 0;
    for qt in ["parser budget", "fsync lease fence", "zstd frame", "agent memory replay", "rollout", "snapshot compaction error trace"] {
        for k in [3usize, 10, 40] {
            let mut qm = Query::new("gamma,alpha,beta", qt);
            qm.k = k;
            qm.fetch = true;
            let mut qa = Query::new("all", qt);
            qa.k = k;
            let rm = ix.search(&s, &qm).unwrap();
            let ra = ix.search(&s, &qa).unwrap();
            assert!(rm.hits.iter().all(|h| h.ns.is_some()));
            for w in rm.hits.windows(2) {
                assert!(w[0].score >= w[1].score, "{qt}: not in score order");
            }
            let key = |h: &nmm_index::Hit, multi: bool| if multi { format!("{}/{}@{}", h.ns.as_deref().unwrap(), h.key, h.offset) } else { format!("{}@{}", h.key, h.offset) };
            let am: std::collections::HashMap<String, f32> = ra.hits.iter().map(|h| (key(h, false), h.score)).collect();
            assert_eq!(rm.hits.len(), ra.hits.len(), "{qt} k={k}");
            let boundary = ra.hits.last().map(|h| h.score).unwrap_or(0.0);
            for h in &rm.hits {
                match am.get(&key(h, true)) {
                    Some(sc) => assert!((sc - h.score).abs() <= 1e-4 * sc.abs().max(1.0), "{qt}: score {} vs reference {sc}", h.score),
                    None => assert!((h.score - boundary).abs() <= 1e-4 * boundary.abs().max(1.0), "{qt} k={k}: {} not in reference top-k and not a boundary tie", key(h, true)),
                }
                // delivered text is the exact referenced bytes
                let all = s.get_bytes(h.ns.as_deref().unwrap(), &h.key, Selector::Version(h.version)).unwrap();
                assert_eq!(h.text.as_deref().unwrap().as_bytes(), &all[h.offset as usize..h.offset as usize + h.len as usize]);
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "{checked}");
    // per-namespace scores differ from global ones (the test would be vacuous otherwise)
    let one = ix.search(&s, &Query::new("alpha", "parser budget")).unwrap();
    let multi = ix.search(&s, &Query::new("alpha,beta,gamma", "parser budget")).unwrap();
    let a1 = one.hits.first().unwrap();
    let m1 = multi.hits.iter().find(|h| h.ns.as_deref() == Some("alpha") && h.key == a1.key && h.offset == a1.offset);
    if let Some(m1) = m1 {
        assert!((m1.score - a1.score).abs() > 1e-3, "global IDF should differ from per-namespace IDF");
    }
}

fn big_doc(topic: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("{topic} step {i}: run command id_{} and record output {}\n", i * 7919 % 100_003, i % 97));
    }
    s
}

fn hit_list(ix: &Index, s: &Store, ns: &str, q: &str) -> Vec<(String, u64, u64, u32, u32, String)> {
    let mut qq = Query::new(ns, q);
    qq.k = 20;
    ix.search(s, &qq).unwrap().hits.into_iter().map(|h| (h.key, h.version, h.offset, h.len, h.also_in, format!("{:.5}", h.score))).collect()
}

/// Phase 1.3 (Workstream B): side-table checkpoints. Opening a partition loads the checkpoint
/// and replays only the log tail; results equal a full replay at every step, across reopen,
/// cache eviction, deletes and new versions; a corrupt checkpoint falls back to the full log.
#[test]
fn side_checkpoints_preserve_hits_across_reopen_eviction_and_corruption() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let ixd = d.path().join("index");
    let queries = ["step 12 command", "record output 5", "alpha", "beta step", "id_31"];
    let mut snapshots: Vec<Vec<Vec<(String, u64, u64, u32, u32, String)>>> = Vec::new();
    for round in 0..5 {
        let mut t = s.begin().unwrap();
        for f in 0..30 {
            let topic = if f % 2 == 0 { "alpha" } else { "beta" };
            t.put_bytes("a", &format!("f{f}.log"), big_doc(&format!("{topic} r{round}"), 400 + 10 * f).as_bytes(), vec![]).unwrap();
        }
        t.put_bytes("b", "other.log", big_doc("beta", 50).as_bytes(), vec![]).unwrap();
        if round == 3 {
            t.delete("a", "f3.log").unwrap();
        }
        t.commit().unwrap();
        let mut ix = Index::open_or_create(&ixd).unwrap();
        // checkpoint every update with this test's small logs; alternate rounds leave a tail
        ix.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: if round % 2 == 0 { 0 } else { u64::MAX }, max_tail: 0 };
        ix.update(&s).unwrap();
        let live: Vec<_> = queries.iter().map(|q| hit_list(&ix, &s, "a", q)).collect();
        // reopen: checkpoint + tail
        let ix2 = Index::open_or_create(&ixd).unwrap();
        let re: Vec<_> = queries.iter().map(|q| hit_list(&ix2, &s, "a", q)).collect();
        assert_eq!(live, re, "round {round}: reopened index differs");
        // eviction churn with a 1-partition cache
        ix2.set_max_open_ns(1);
        for q in &queries {
            assert_eq!(hit_list(&ix2, &s, "a", q), hit_list(&ix, &s, "a", q));
            let _ = hit_list(&ix2, &s, "b", q);
        }
        assert!(ix2.cache_stats().evictions > 0);
        assert!(ix2.verify_checkpoints().unwrap().is_empty());
        snapshots.push(live);
    }
    // Phase 1.4: generations have unique names; after GC exactly one remains per partition.
    let gens = checkpoint_generations(&ixd.join("ns/a"));
    assert_eq!(gens.len(), 1, "expected exactly one live generation, found {gens:?}");
    let ck = gens[0].clone();
    let ix = Index::open_or_create(&ixd).unwrap();
    let _ = hit_list(&ix, &s, "a", "alpha");
    let st = ix.cache_stats();
    assert_eq!(st.checkpoint_opens, 1);
    assert!(st.side_mapped_bytes > 0 || std::env::var_os("NMM_INDEX_NO_MMAP").is_some());
    // a corrupt checkpoint is rejected and the full log is replayed: same hits
    let mut b = std::fs::read(&ck).unwrap();
    b[20] ^= 0xff; // header (log_len field): caught by the header checksum
    overwrite(&ck, &b);
    let ix3 = Index::open_or_create(&ixd).unwrap();
    let after: Vec<_> = queries.iter().map(|q| hit_list(&ix3, &s, "a", q)).collect();
    assert_eq!(&after, snapshots.last().unwrap());
    assert_eq!(ix3.cache_stats().rejected_checkpoints, 1);
}

/// Phase 1.3 audit E1: an `update` that fails part-way (here: a store read fails verification)
/// used to leave side-table entries in memory without their log records or Tantivy documents.
/// The next successful update then wrote occurrence records referencing keys and fragments that
/// exist in no log, so the fragments were unsearchable and the partition could not be reopened
/// ("side log reference out of range"). The failed instance must be discarded.
#[test]
fn failed_update_leaves_partition_consistent_with_its_log() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let ixd = d.path().join("index");
    let ix = Index::open_or_create(&ixd).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("n", "seed.txt", b"seed document\n", vec![]).unwrap();
    t.commit().unwrap();
    ix.update(&s).unwrap();
    let segs = |p: &std::path::Path| -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(p.join("seg")).unwrap().map(|e| e.unwrap().path()).collect()
    };
    let before = segs(d.path());
    let mut t = s.begin().unwrap();
    t.put_bytes("n", "x.txt", doc("xenon", 200).as_bytes(), vec![]).unwrap();
    t.commit().unwrap();
    let mid = segs(d.path());
    let mut t = s.begin().unwrap();
    t.put_bytes("n", "y.txt", doc("yttrium", 200).as_bytes(), vec![]).unwrap();
    t.commit().unwrap();
    let y_seg = segs(d.path()).difference(&mid).next().unwrap().clone();
    assert!(mid.difference(&before).count() == 1);
    let good = std::fs::read(&y_seg).unwrap();
    let mut bad = good.clone();
    bad[8 + 20] ^= 0x55; // inside the first frame
    std::fs::write(&y_seg, &bad).unwrap();
    assert!(ix.update(&s).is_err(), "update must fail on a corrupt frame");
    std::fs::write(&y_seg, &good).unwrap();
    ix.update(&s).unwrap();
    assert_eq!(ix.search(&s, &Query::new("n", "xenon")).unwrap().hits.len(), 10, "x.txt not searchable after the retried update");
    let ix2 = Index::open_or_create(&ixd).expect("index reopens");
    let r = ix2.search(&s, &Query::new("n", "xenon")).expect("partition reopens after a failed update");
    assert_eq!(r.hits.len(), 10);
    assert_eq!(ix2.search(&s, &Query::new("n", "yttrium")).unwrap().hits.len(), 10);
}

/// Phase 1.3 audit E2: partitions commit before `index/meta.json` records the global seq. A crash
/// between the two (simulated by restoring the previous meta.json) made the next update re-index
/// versions the partition had already committed: every occurrence was recorded twice (`also_in`
/// inflated, side log doubled). The partition's committed seq must be authoritative.
#[test]
fn update_after_crash_before_meta_save_does_not_duplicate_occurrences() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let ixd = d.path().join("index");
    let ix = Index::open_or_create(&ixd).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("n", "seed.txt", b"seed\n", vec![]).unwrap();
    t.commit().unwrap();
    ix.update(&s).unwrap();
    let seed_seq = ix.indexed_seq();
    let meta_before = std::fs::read(ixd.join("meta.json")).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("n", "a.txt", doc("gamma", 100).as_bytes(), vec![]).unwrap();
    t.put_bytes("n", "copy.txt", doc("gamma", 100).as_bytes(), vec![]).unwrap();
    t.commit().unwrap();
    ix.update(&s).unwrap();
    let occ = ix.occurrences();
    let hits = hit_list(&ix, &s, "n", "gamma request 7");
    drop(ix);
    std::fs::write(ixd.join("meta.json"), &meta_before).unwrap(); // crash before save_meta
    let ix = Index::open_or_create(&ixd).unwrap();
    assert_eq!(ix.indexed_seq(), seed_seq);
    ix.update(&s).unwrap();
    assert_eq!(ix.indexed_seq(), s.seq());
    assert_eq!(ix.occurrences(), occ, "occurrences were indexed twice");
    assert_eq!(hit_list(&ix, &s, "n", "gamma request 7"), hits, "also_in / hits changed by the retried update");
}

/// Checkpoint generation files of a partition directory (Phase 1.4 naming), sorted.
fn checkpoint_generations(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("frags.") && n.ends_with(".ckpt")))
        .collect();
    v.sort();
    v
}

/// Replace a (read-only) file's contents, as an external corruption would.
fn overwrite(p: &std::path::Path, b: &[u8]) {
    let _ = std::fs::remove_file(p);
    std::fs::write(p, b).unwrap();
}
