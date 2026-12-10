use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_index::{Index, Query};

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
    ix.update(&s).unwrap();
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

    // Interrupted update: append garbage to the side log; reopen truncates to the committed length.
    drop(ix);
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(d.path().join("index/frags.log")).unwrap().write_all(&[9, 9, 9]).unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    assert_eq!(ix.search(&s, &Query::new("code", "zebra")).unwrap().hits.len(), 1);

    // Rebuild from scratch gives the same answer (index is derived state).
    drop(ix);
    std::fs::remove_dir_all(d.path().join("index")).unwrap();
    let ix = Index::open_or_create(&d.path().join("index")).unwrap();
    ix.update(&s).unwrap();
    assert_eq!(ix.search(&s, &Query::new("code", "zebra")).unwrap().hits.len(), 1);
}
