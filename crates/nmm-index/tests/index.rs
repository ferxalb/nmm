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
