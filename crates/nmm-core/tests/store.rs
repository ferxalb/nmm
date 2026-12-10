use nmm_core::backend::{Backend, FaultBackend, LocalBackend};
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_core::chunker::ChunkParams;
use nmm_core::Error;
use rand::{Rng, RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn small_cfg() -> StoreConfig {
    StoreConfig { chunk: ChunkParams { min: 1024, avg: 4096, max: 16384 }, segment_target: 256 << 10, ..Default::default() }
}

fn data(seed: u64, n: usize) -> Vec<u8> {
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    // semi-compressible: words from a small vocabulary
    let words = ["alpha ", "beta ", "gamma ", "delta\n", "agent ", "memory ", "store ", "{\"k\": 1}\n"];
    let mut v = Vec::with_capacity(n);
    while v.len() < n { v.extend_from_slice(words[r.random_range(0..words.len())].as_bytes()); }
    v.truncate(n);
    v
}

#[test]
fn roundtrip_versions_dedup_ranges() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let a = data(1, 300_000);
    let mut b = a.clone();
    b[150_000..150_010].copy_from_slice(b"EDITEDEDIT");
    let mut t = s.begin().unwrap();
    let p1 = t.put_bytes("ns", "f.txt", &a, vec![]).unwrap();
    t.put_bytes("ns", "empty", b"", vec![]).unwrap();
    t.commit().unwrap();
    let mut t = s.begin().unwrap();
    let p2 = t.put_bytes("ns", "f.txt", &b, vec![("content-type".into(), "text/plain".into())]).unwrap();
    t.commit().unwrap();
    assert_eq!((p1.version, p2.version), (1, 2));
    let mut t = s.begin().unwrap();
    let again = t.put_bytes("ns", "f.txt", &b, vec![("content-type".into(), "text/plain".into())]).unwrap();
    assert!(again.unchanged && again.version == 2, "identical re-put is idempotent");
    t.commit().unwrap();
    assert!(p2.new_bytes < 3 * 16384, "edit should store only a few chunks, stored {}", p2.new_bytes);
    // reopen from disk and read everything back
    drop(s);
    let s = Store::open_local(d.path()).unwrap();
    assert_eq!(s.get_bytes("ns", "f.txt", Selector::Version(1)).unwrap(), a);
    assert_eq!(s.get_bytes("ns", "f.txt", Selector::Latest).unwrap(), b);
    assert_eq!(s.get_bytes("ns", "empty", Selector::Latest).unwrap(), b"");
    let o = s.head("ns", "f.txt", Selector::Latest).unwrap();
    for (off, len) in [(0u64, 10u64), (149_990, 40), (299_990, 100), (4095, 2), (0, 300_000)] {
        let end = (off + len).min(b.len() as u64);
        assert_eq!(s.read_range(&o, off, len).unwrap(), &b[off as usize..end as usize]);
    }
    let rep = s.verify(true).unwrap();
    assert!(rep.errors.is_empty() && rep.orphans.is_empty(), "{rep:?}");
    let st = s.stats().unwrap();
    assert!(st.dedup_ratio > 1.8, "{st:?}");
}

#[test]
fn delete_snapshot_and_asof() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("mem", "k", b"one", vec![]).unwrap();
    let c1 = t.commit().unwrap();
    let mut t = s.begin().unwrap();
    t.snapshot("before-delete").unwrap();
    t.delete("mem", "k").unwrap();
    t.commit().unwrap();
    assert!(matches!(s.head("mem", "k", Selector::Latest), Err(Error::NotFound(_))));
    let snap = s.snapshot_seq("before-delete").unwrap();
    assert_eq!(snap, c1.seq);
    assert_eq!(s.get_bytes("mem", "k", Selector::AsOfSeq(snap)).unwrap(), b"one");
}

#[test]
fn second_writer_is_fenced() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let _w = Store::open_local_writer(d.path()).unwrap();
    assert!(matches!(Store::open_local_writer(d.path()), Err(Error::Conflict(_))));
    // Even bypassing the lock, the exclusive manifest create fences a stale writer.
    let b: Arc<dyn Backend> = Arc::new(LocalBackend::open(d.path()).unwrap());
    let s1 = Store::open(b.clone()).unwrap();
    let s2 = Store::open(b).unwrap();
    let mut t1 = s1.begin().unwrap();
    t1.put_bytes("n", "a", b"1", vec![]).unwrap();
    let mut t2 = s2.begin().unwrap();
    t2.put_bytes("n", "a", b"2", vec![]).unwrap();
    t1.commit().unwrap();
    assert!(matches!(t2.commit(), Err(Error::Conflict(_))));
}

/// SQLite-style sliding fault injection: fail the N-th mutating I/O of a commit for every N.
/// After each failure, a fresh open must see either the complete previous state or the complete
/// new state (never partial), and verify must pass.
#[test]
fn sliding_fault_injection_is_atomic() {
    for fail_at in 0..12 {
        let d = tempfile::tempdir().unwrap();
        Store::init_local(d.path(), small_cfg()).unwrap();
        let base = data(7, 100_000);
        {
            let s = Store::open_local_writer(d.path()).unwrap();
            let mut t = s.begin().unwrap();
            t.put_bytes("ns", "base", &base, vec![]).unwrap();
            t.commit().unwrap();
        }
        let fb = Arc::new(FaultBackend::new(LocalBackend::open(d.path()).unwrap()));
        let s = Store::open(fb.clone() as Arc<dyn Backend>).unwrap();
        fb.fail_after_ops.store(fail_at, Ordering::SeqCst);
        let big = data(8, 1_500_000); // spans several segments (segment_target = 256 KiB)
        let res = (|| { let mut t = s.begin()?; t.put_bytes("ns", "big", &big, vec![])?; t.put_bytes("ns", "base", b"v2", vec![])?; t.commit() })();
        drop(s);
        let s = Store::open_local(d.path()).unwrap();
        match res {
            Ok(_) => {
                assert_eq!(s.get_bytes("ns", "big", Selector::Latest).unwrap(), big);
                assert_eq!(s.get_bytes("ns", "base", Selector::Latest).unwrap(), b"v2");
            }
            Err(_) => {
                assert!(s.head("ns", "big", Selector::Latest).is_err(), "fail_at={fail_at}: partial commit visible");
                assert_eq!(s.get_bytes("ns", "base", Selector::Latest).unwrap(), base);
            }
        }
        let rep = s.verify(true).unwrap();
        assert!(rep.errors.is_empty(), "fail_at={fail_at}: {:?}", rep.errors);
    }
}

#[test]
fn enospc_fails_cleanly_and_store_stays_usable() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let fb = Arc::new(FaultBackend::new(LocalBackend::open(d.path()).unwrap()));
    let s = Store::open(fb.clone() as Arc<dyn Backend>).unwrap();
    fb.space_left.store(600_000, Ordering::SeqCst);
    let mut r = ChaCha8Rng::seed_from_u64(3);
    let mut rnd = vec![0u8; 2_000_000];
    r.fill_bytes(&mut rnd);
    let res = (|| { let mut t = s.begin()?; t.put_bytes("ns", "rnd", &rnd, vec![])?; t.commit() })();
    assert!(res.is_err());
    fb.space_left.store(-1, Ordering::SeqCst);
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "small", b"after enospc", vec![]).unwrap();
    t.commit().unwrap();
    let s2 = Store::open_local(d.path()).unwrap();
    assert!(s2.head("ns", "rnd", Selector::Latest).is_err());
    assert_eq!(s2.get_bytes("ns", "small", Selector::Latest).unwrap(), b"after enospc");
    let rep = s2.verify(true).unwrap();
    assert!(rep.errors.is_empty(), "{rep:?}");
    assert!(!rep.orphans.is_empty(), "segments written before ENOSPC are reported as orphans");
}

/// Flip bytes at random positions of every segment; reads must fail loudly (never return wrong
/// bytes) and deep verify must report the damage.
#[test]
fn corruption_is_detected_never_silently_returned() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let a = data(11, 400_000);
    {
        let s = Store::open_local_writer(d.path()).unwrap();
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "a", &a, vec![]).unwrap();
        t.commit().unwrap();
    }
    let segs: Vec<_> = std::fs::read_dir(d.path().join("seg")).unwrap().map(|e| e.unwrap().path()).collect();
    let mut rng = ChaCha8Rng::seed_from_u64(99);
    for trial in 0..40 {
        let p = &segs[trial % segs.len()];
        let orig = std::fs::read(p).unwrap();
        let mut bad = orig.clone();
        let i = rng.random_range(8..bad.len());
        bad[i] ^= 1 << rng.random_range(0..8);
        std::fs::write(p, &bad).unwrap();
        match Store::open_local(d.path()) {
            Err(_) => {} // footer damage: refuses to open
            Ok(s) => {
                match s.get_bytes("ns", "a", Selector::Latest) {
                    Ok(got) => assert_eq!(got, a, "trial {trial}: corrupted bytes returned silently"),
                    Err(_) => assert!(!s.verify(true).unwrap().errors.is_empty(), "trial {trial}: verify missed corruption"),
                }
            }
        }
        std::fs::write(p, &orig).unwrap();
    }
}

#[test]
fn torn_newest_manifest_falls_back() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    {
        let s = Store::open_local_writer(d.path()).unwrap();
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "a", b"hello", vec![]).unwrap();
        t.commit().unwrap();
    }
    // Simulate a torn (unacknowledged) publication of manifest 2.
    std::fs::write(d.path().join("manifest/00000000000000000002.json"), b"{\"format\":1,\"se").unwrap();
    let s = Store::open_local(d.path()).unwrap();
    assert_eq!(s.seq(), 1);
    assert_eq!(s.get_bytes("ns", "a", Selector::Latest).unwrap(), b"hello");
    assert!(!s.warnings().is_empty());
}

/// Readers in other "processes" (separate Store instances) refresh while a writer commits:
/// every observed state must be a complete prefix of the commit sequence, and every read must
/// return exactly the bytes that commit wrote.
#[test]
fn concurrent_readers_see_only_complete_commits() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let root = d.path().to_owned();
    let writer = std::thread::spawn({
        let root = root.clone();
        move || {
            let s = Store::open_local_writer(&root).unwrap();
            for i in 0..40u64 {
                let mut t = s.begin().unwrap();
                // Each commit writes a pair of objects that must always be observed together.
                t.put_bytes("ns", "a", &data(i, 50_000 + i as usize * 1000), vec![]).unwrap();
                t.put_bytes("ns", "b", &data(i + 1000, 30_000), vec![]).unwrap();
                t.commit().unwrap();
            }
        }
    });
    let readers: Vec<_> = (0..3).map(|_| {
        let root = root.clone();
        std::thread::spawn(move || {
            let s = Store::open_local(&root).unwrap();
            let mut seen = 0;
            for _ in 0..200 {
                s.refresh().unwrap();
                if let (Ok(a), Ok(b)) = (s.head("ns", "a", Selector::Latest), s.head("ns", "b", Selector::Latest)) {
                    assert_eq!(a.version, b.version, "torn view across a commit");
                    let i = a.version - 1;
                    assert_eq!(s.get_bytes("ns", "a", Selector::Version(a.version)).unwrap(), data(i, 50_000 + i as usize * 1000));
                    seen = seen.max(a.version);
                }
            }
            seen
        })
    }).collect();
    writer.join().unwrap();
    for r in readers {
        r.join().unwrap();
    }
    let s = Store::open_local(&root).unwrap();
    assert_eq!(s.head("ns", "a", Selector::Latest).unwrap().version, 40);
}

// ---------------------------------------------------------------- Phase 1: batch ingest and grouped frames

fn grouped_cfg() -> StoreConfig {
    let mut c = small_cfg();
    c.features.push("group-frames".into());
    c.policies.insert("g".into(), nmm_core::NsPolicy { group_bytes: Some(64 << 10), ..Default::default() });
    c
}

fn corpus() -> Vec<(String, Vec<u8>)> {
    // directories of related, partly shared objects + empties + duplicates + a large one
    let mut v = Vec::new();
    for d in 0..6 {
        let base = data(100 + d, 40_000);
        for f in 0..5 {
            let mut x = base.clone();
            x.extend_from_slice(&data(1000 * d + f, 3000 + (f as usize) * 700));
            v.push((format!("inst{d}/run{f}.jsonl"), x));
        }
    }
    v.push(("empty".into(), vec![]));
    v.push(("dup/a".into(), data(5, 5000)));
    v.push(("dup/b".into(), data(5, 5000)));
    v.push(("big.bin".into(), data(9, 600_000)));
    v
}

#[test]
fn batch_matches_serial_and_grouped_roundtrips_after_reopen() {
    let c = corpus();
    // reference: serial puts, no groups
    let d0 = tempfile::tempdir().unwrap();
    let cfg0 = small_cfg();
    let key = cfg0.tenant_key.clone();
    Store::init_local(d0.path(), cfg0.clone()).unwrap();
    let s0 = Store::open_local_writer(d0.path()).unwrap();
    let mut t = s0.begin().unwrap();
    let ref_stats: Vec<_> = c.iter().map(|(k, b)| t.put_bytes("g", k, b, vec![]).unwrap()).collect();
    t.commit().unwrap();
    for (name, mut cfg) in [("plain-batch", small_cfg()), ("grouped-batch", grouped_cfg())] {
        cfg.tenant_key = key.clone(); // same tenant => comparable identities
        let d = tempfile::tempdir().unwrap();
        Store::init_local(d.path(), cfg).unwrap();
        let s = Store::open_local_writer(d.path()).unwrap();
        let mut t = s.begin().unwrap();
        let items: Vec<_> = c.iter().map(|(k, b)| nmm_core::BatchItem { key: k, data: b, meta: vec![] }).collect();
        let st = t.put_batch("g", &items).unwrap();
        t.commit().unwrap();
        // identical identities (roots/chunk lists) to the serial path, independent of grouping
        for (a, b) in st.iter().zip(&ref_stats) {
            assert_eq!((a.size, &a.root, a.chunks, a.version), (b.size, &b.root, b.chunks, b.version), "{name}");
        }
        drop(s);
        let s = Store::open_local(d.path()).unwrap(); // reopen: footers re-parsed, group extents rebuilt
        for (k, b) in &c {
            assert_eq!(&s.get_bytes("g", k, Selector::Latest).unwrap(), b, "{name} {k}");
            if b.len() > 10_000 {
                let o = s.head("g", k, Selector::Latest).unwrap();
                assert_eq!(s.read_range(&o, 7_777, 9_000).unwrap(), b[7_777..16_777]);
            }
        }
        let v = s.verify(true).unwrap();
        assert!(v.errors.is_empty(), "{name}: {:?}", v.errors);
        let stats = s.stats().unwrap();
        if name == "grouped-batch" {
            let plain = Store::open_local(d0.path()).unwrap().stats().unwrap();
            assert!(stats.stored_frame_bytes < plain.stored_frame_bytes, "grouping must help on related objects: {} vs {}", stats.stored_frame_bytes, plain.stored_frame_bytes);
        }
    }
}

#[test]
fn grouped_frame_corruption_is_detected() {
    let c = corpus();
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), grouped_cfg()).unwrap();
    {
        let s = Store::open_local_writer(d.path()).unwrap();
        let mut t = s.begin().unwrap();
        let items: Vec<_> = c.iter().map(|(k, b)| nmm_core::BatchItem { key: k, data: b, meta: vec![] }).collect();
        t.put_batch("g", &items).unwrap();
        t.commit().unwrap();
    }
    let seg = std::fs::read_dir(d.path().join("seg")).unwrap().next().unwrap().unwrap().path();
    let mut bytes = std::fs::read(&seg).unwrap();
    bytes[200] ^= 0x55; // inside a frame, not the footer
    std::fs::write(&seg, &bytes).unwrap();
    let s = Store::open_local(d.path()).unwrap();
    assert!(!s.verify(true).unwrap().errors.is_empty(), "deep verify must flag a flipped frame bit");
    let mut bad = 0;
    for (k, b) in &c {
        match s.get_bytes("g", k, Selector::Latest) {
            Ok(got) => assert_eq!(&got, b, "wrong bytes returned silently for {k}"),
            Err(_) => bad += 1,
        }
    }
    assert!(bad > 0);
}

#[test]
fn unknown_feature_refuses_to_open_and_old_configs_still_open() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let p = d.path().join("NMM-CONFIG.json");
    let mut j: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    // Phase-0 config files have neither field: must open.
    j.as_object_mut().unwrap().remove("policies");
    j.as_object_mut().unwrap().remove("features");
    std::fs::write(&p, serde_json::to_vec(&j).unwrap()).unwrap();
    Store::open_local(d.path()).unwrap();
    j["features"] = serde_json::json!(["from-the-future"]);
    std::fs::write(&p, serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(Store::open_local(d.path()).is_err());
}
