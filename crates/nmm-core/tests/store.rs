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
    // Phase 1.5 (R-5): losing the manifest race is a definitive abort (was `Conflict`).
    assert!(matches!(t2.commit(), Err(Error::Aborted(_))));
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

// ---------------------------------------------------------------- Phase 1: checkpoints and GC

use std::time::Duration;

fn many_commits(d: &std::path::Path, n: usize) -> Vec<(String, Vec<u8>)> {
    let mut cfg = small_cfg();
    cfg.segment_target = 1 << 10;
    Store::init_local(d, cfg).unwrap();
    let s = Store::open_local_writer(d).unwrap();
    let mut all = Vec::new();
    for i in 0..n {
        let mut t = s.begin().unwrap();
        let k = format!("k{i}");
        let v = data(i as u64, 6_000 + i * 10);
        t.put_bytes("ns", &k, &v, vec![]).unwrap();
        if i == n / 2 { t.snapshot("mid").unwrap(); }
        t.commit().unwrap();
        all.push((k, v));
    }
    all
}

#[test]
fn checkpoint_opens_with_fewer_reads_and_survives_corruption_and_staleness() {
    let d = tempfile::tempdir().unwrap();
    let all = many_commits(d.path(), 40);
    let reads = |p: &std::path::Path| { let b = Arc::new(LocalBackend::open(p).unwrap()); let s = Store::open(b.clone()).unwrap(); (b.io_stats().read_ops, s) };
    let (plain_ops, _) = reads(d.path());
    let s = Store::open_local(d.path()).unwrap();
    let seq = s.checkpoint().unwrap();
    assert_eq!(seq, 40);
    let (ck_ops, s2) = reads(d.path());
    assert!(ck_ops * 5 < plain_ops, "checkpoint open must need far fewer backend reads: {ck_ops} vs {plain_ops}");
    assert!(s2.warnings().is_empty());
    for (k, v) in &all { assert_eq!(&s2.get_bytes("ns", k, Selector::Latest).unwrap(), v); }
    // stale checkpoint: more commits after it => prefix + footer scan of the rest
    drop(s2);
    {
        let w = Store::open_local_writer(d.path()).unwrap();
        let mut t = w.begin().unwrap();
        t.put_bytes("ns", "after", b"written after the checkpoint", vec![]).unwrap();
        t.commit().unwrap();
    }
    let s3 = Store::open_local(d.path()).unwrap();
    assert_eq!(s3.get_bytes("ns", "after", Selector::Latest).unwrap(), b"written after the checkpoint");
    assert!(s3.warnings().is_empty());
    // corrupt checkpoint: ignored with a warning, results identical
    let ck = std::fs::read_dir(d.path().join("ckpt")).unwrap().next().unwrap().unwrap().path();
    let mut b = std::fs::read(&ck).unwrap();
    let n = b.len(); b[n / 2] ^= 1;
    std::fs::write(&ck, b).unwrap();
    let s4 = Store::open_local(d.path()).unwrap();
    assert!(s4.warnings().iter().any(|w| w.contains("checkpoint ignored")));
    for (k, v) in &all { assert_eq!(&s4.get_bytes("ns", k, Selector::Latest).unwrap(), v); }
    assert!(s4.verify(true).unwrap().errors.is_empty());
}

#[test]
fn gc_never_deletes_reachable_data_and_is_resumable() {
    let d = tempfile::tempdir().unwrap();
    let all = many_commits(d.path(), 12);
    // manufacture orphans (crashed writers): copies of a live segment under foreign names
    let segs: Vec<_> = std::fs::read_dir(d.path().join("seg")).unwrap().map(|e| e.unwrap().path()).collect();
    for i in 0..5 { std::fs::copy(&segs[0], d.path().join("seg").join(format!("{:032x}.nseg", 0xdead0000u64 + i))).unwrap(); }
    let s = Store::open_local(d.path()).unwrap();
    assert_eq!(s.verify(false).unwrap().orphans.len(), 5);
    // default grace (30 min): everything is "young" => nothing deleted
    let r = s.gc(&nmm_core::GcOptions::default()).unwrap();
    assert_eq!((r.orphan_segments_deleted, r.young_orphans_kept), (0, 5));
    // dry run reports but deletes nothing
    let g0 = nmm_core::GcOptions { grace: Duration::ZERO, dry_run: true, ..Default::default() };
    assert_eq!(s.gc(&g0).unwrap().orphan_segments_deleted, 5);
    assert_eq!(s.verify(false).unwrap().orphans.len(), 5);
    // interrupted run: only some orphans are gone; a second run completes it
    for i in 0..2 { std::fs::remove_file(d.path().join("seg").join(format!("{:032x}.nseg", 0xdead0000u64 + i))).unwrap(); }
    let g = nmm_core::GcOptions { grace: Duration::ZERO, keep_manifests: 4, ..Default::default() };
    let r = s.gc(&g).unwrap();
    assert_eq!((r.orphan_segments_deleted, r.errors.len()), (3, 0));
    assert!(r.manifests_deleted >= 8);
    assert_eq!(s.gc(&g).unwrap().orphan_segments_deleted, 0);
    // everything reachable (incl. the snapshot's era) is intact, also from a fresh open
    let s2 = Store::open_local(d.path()).unwrap();
    let v = s2.verify(true).unwrap();
    assert!(v.errors.is_empty() && v.orphans.is_empty(), "{v:?}");
    for (k, b) in &all { assert_eq!(&s2.get_bytes("ns", k, Selector::Latest).unwrap(), b); }
    let mid = s2.snapshot_seq("mid").unwrap();
    assert!(s2.get_bytes("ns", "k0", Selector::AsOfSeq(mid)).is_ok());
}

#[test]
fn stalled_writer_is_fenced_by_lease_before_gc_can_hurt_it() {
    let d = tempfile::tempdir().unwrap();
    let mut cfg = small_cfg();
    cfg.segment_target = 1 << 10; // seal (upload) segments before commit
    Store::init_local(d.path(), cfg).unwrap();
    let mut w = Store::open_local_writer(d.path()).unwrap();
    w.set_writer_lease(Duration::from_millis(1));
    let mut t = w.begin().unwrap();
    t.put_bytes("ns", "stalled", &data(77, 50_000), vec![]).unwrap(); // uploads orphan segments now
    std::thread::sleep(Duration::from_millis(20)); // the writer stalls beyond its lease
    let r = Store::open_local(d.path()).unwrap().gc(&nmm_core::GcOptions { grace: Duration::ZERO, ..Default::default() }).unwrap();
    assert!(r.orphan_segments_deleted > 0, "the stalled writer's segments are legitimately collected");
    // ...and the stalled writer must now refuse to commit rather than publish a manifest with dangling segments
    assert!(matches!(t.commit(), Err(Error::Conflict(m)) if m.contains("lease")));
    let s = Store::open_local(d.path()).unwrap();
    assert!(s.verify(true).unwrap().errors.is_empty());
    assert!(s.head("ns", "stalled", Selector::Latest).is_err());
    drop(w);
    // a healthy writer within its lease is untouched by a default-grace GC
    let w2 = Store::open_local_writer(d.path()).unwrap();
    let mut t = w2.begin().unwrap();
    t.put_bytes("ns", "ok", &data(78, 50_000), vec![]).unwrap();
    let r = Store::open_local(d.path()).unwrap().gc(&nmm_core::GcOptions::default()).unwrap();
    assert_eq!(r.orphan_segments_deleted, 0);
    t.commit().unwrap();
    assert!(Store::open_local(d.path()).unwrap().verify(true).unwrap().errors.is_empty());
}

#[test]
fn stale_writer_cannot_recreate_a_garbage_collected_manifest() {
    // The SlateDB RFC 0026 hazard: writer W prepares seq k+1 on a stale view and stalls; others
    // advance and GC deletes manifest k+1; W then resumes. create_if_absent(k+1) now *succeeds*.
    let d = tempfile::tempdir().unwrap();
    let mut cfg = small_cfg();
    cfg.segment_target = 1 << 30; // no early upload: the stalled txn holds only memory, so the lease cannot catch it
    Store::init_local(d.path(), cfg).unwrap();
    let stale = Store::open_local(d.path()).unwrap(); // no OS lock: the hard fence is the manifest
    let mut t = stale.begin().unwrap();
    t.put_bytes("ns", "zombie", b"must never be acknowledged", vec![]).unwrap();
    {
        let w = Store::open_local(d.path()).unwrap(); // (open_local_writer would also wipe the zombie's staging dir)
        for i in 0..20 {
            let mut x = w.begin().unwrap();
            x.put_bytes("ns", &format!("k{i}"), &data(i, 3000), vec![]).unwrap();
            x.commit().unwrap();
        }
        let r = w.gc(&nmm_core::GcOptions { keep_manifests: 4, ..Default::default() }).unwrap();
        assert!(r.manifests_deleted > 10);
        assert!(!d.path().join("manifest/00000000000000000001.json").exists(), "premise: manifest 1 was collected");
    }
    let r = t.commit();
    // Phase 1.5 (R-5): fenced by the GC boundary is a definitive abort (was `Conflict`).
    assert!(matches!(&r, Err(Error::Aborted(m)) if m.contains("GC boundary")), "{r:?}");
    let s = Store::open_local(d.path()).unwrap();
    assert!(s.head("ns", "zombie", Selector::Latest).is_err());
    assert_eq!(s.seq(), 20);
    assert!(s.verify(true).unwrap().errors.is_empty());
}

// ---------------------------------------------------------------- Phase 1.1: compaction and reader pins

#[test]
fn compaction_reclaims_old_versions_while_preserving_snapshots_and_pins() {
    let d = tempfile::tempdir().unwrap();
    let mut cfg = small_cfg();
    cfg.features.push("group-frames".into());
    cfg.policies.insert("g".into(), nmm_core::NsPolicy { group_bytes: Some(64 << 10), ..Default::default() });
    Store::init_local(d.path(), cfg).unwrap();
    let w = Store::open_local_writer(d.path()).unwrap();

    // Write 5 versions of "doc", snapshot after v2, delete "ephemeral", write grouped frames.
    let v1 = data(1, 50_000);
    let v2 = data(2, 50_000);
    let v3 = data(3, 50_000);
    let v4 = data(4, 50_000);
    let v5 = data(5, 50_000);
    let g1 = data(20, 25_000);
    let g2 = data(21, 25_000);
    let g2_new = data(22, 25_000);

    for (i, buf) in [&v1, &v2, &v3, &v4, &v5].iter().enumerate() {
        let mut t = w.begin().unwrap();
        t.put_bytes("ns", "doc", buf, vec![]).unwrap();
        if i == 0 {
            t.put_bytes("ns", "ephemeral", &data(99, 30_000), vec![]).unwrap();
            t.put_batch("g", &[
                nmm_core::BatchItem { key: "dir/a", data: &g1, meta: vec![] },
                nmm_core::BatchItem { key: "dir/b", data: &g2, meta: vec![] },
            ]).unwrap();
        }
        if i == 2 {
            t.snapshot("after-v2").unwrap(); // snapshot captures seq before this commit (= v2)
            t.delete("ns", "ephemeral").unwrap();
            t.put_batch("g", &[nmm_core::BatchItem { key: "dir/b", data: &g2_new, meta: vec![] }]).unwrap();
        }
        t.commit().unwrap();
    }

    // Open an active reader and pin its current manifest seq before compaction.
    let reader = Store::open_local(d.path()).unwrap();
    let pin = reader.pin_snapshot("active-reader", Some(Duration::from_secs(60))).unwrap();

    // Dry-run compaction must not modify manifest seq or bytes.
    let seq_before = w.seq();
    let dry = w.compact(&nmm_core::CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, dry_run: true, ..Default::default() }).unwrap();
    assert!(dry.versions_pruned > 0);
    assert_eq!(w.seq(), seq_before);

    // Real compaction: keep latest 1 version + anything reachable from snapshots/pins.
    let rep = w.compact(&nmm_core::CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, dry_run: false, ..Default::default() }).unwrap();
    assert!(rep.versions_pruned >= 2, "expected old unpinned versions pruned: {rep:?}");
    assert!(rep.chunks_reclaimed > 0, "expected dead chunks reclaimed: {rep:?}");
    assert_eq!(rep.manifest_seq, seq_before + 1);

    // GC while reader pin is active MUST NOT delete segments referenced by the pinned manifest!
    let gc1 = w.gc(&nmm_core::GcOptions { grace: Duration::ZERO, keep_manifests: 2, ..Default::default() }).unwrap();
    let _ = gc1;
    // Active reader still reads old v3 cleanly without refreshing because its pinned segments are intact!
    assert_eq!(reader.get_bytes("ns", "doc", Selector::Version(3)).unwrap(), v3);
    // And reader can refresh across compaction cleanly!
    assert!(reader.refresh().unwrap());
    assert_eq!(reader.get_bytes("ns", "doc", Selector::Latest).unwrap(), v5);

    // Unpin, then GC reclaims superseded segments cleanly.
    reader.unpin(&pin.id).unwrap();
    let gc2 = w.gc(&nmm_core::GcOptions { grace: Duration::ZERO, keep_manifests: 2, ..Default::default() }).unwrap();
    assert!(gc2.orphan_segments_deleted > 0, "expected superseded segments reclaimed after unpin: {gc2:?}");

    // Fresh open verifies 0 errors, latest versions intact, AND named snapshot "after-v2" still resolves to v2!
    let fresh = Store::open_local(d.path()).unwrap();
    let vr = fresh.verify(true).unwrap();
    assert!(vr.errors.is_empty() && vr.orphans.is_empty(), "{vr:?}");
    assert_eq!(fresh.get_bytes("ns", "doc", Selector::Latest).unwrap(), v5);
    assert_eq!(fresh.get_bytes("g", "dir/a", Selector::Latest).unwrap(), g1);
    assert_eq!(fresh.get_bytes("g", "dir/b", Selector::Latest).unwrap(), g2_new);
    let snap_seq = fresh.snapshot_seq("after-v2").unwrap();
    assert_eq!(fresh.get_bytes("ns", "doc", Selector::AsOfSeq(snap_seq)).unwrap(), v2);
    // Unpinned intermediate versions (v1, v3, v4) were pruned.
    assert!(fresh.head("ns", "doc", Selector::Version(1)).is_err());
    assert!(fresh.head("ns", "doc", Selector::Version(4)).is_err());
}


/// Phase 1.5 regression. `refresh` read the in-memory state under the read lock and applied the
/// new segments under the write lock. A commit installed by another thread in between was then
/// applied twice (its segments appended again, shifting every later chunk location), or an
/// older manifest was installed over it. The writer's state must stay identical to a fresh open.
#[test]
fn concurrent_refresh_never_rewinds_or_corrupts_the_writer_state() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let s = Arc::new(Store::open_local_writer(d.path()).unwrap());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let refresher = {
        let (s, stop) = (s.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut last = 0;
            while !stop.load(Ordering::Relaxed) {
                s.refresh().unwrap();
                let seq = s.seq();
                assert!(seq >= last, "visible state went back from {last} to {seq}");
                last = seq;
            }
        })
    };
    for i in 0..400u64 {
        let v = data(i, 64 + (i as usize % 7) * 300);
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", &format!("k{i}"), &v, vec![]).unwrap();
        t.commit().unwrap();
        assert_eq!(s.get_bytes("ns", &format!("k{i}"), Selector::Latest).unwrap(), v, "k{i} right after its commit");
    }
    stop.store(true, Ordering::Relaxed);
    refresher.join().unwrap();
    let fresh = Store::open_local(d.path()).unwrap();
    assert_eq!(s.seq(), fresh.seq());
    assert_eq!(s.stats().unwrap().segments, fresh.stats().unwrap().segments);
    for i in 0..400u64 {
        let k = format!("k{i}");
        assert_eq!(s.get_bytes("ns", &k, Selector::Latest).unwrap(), fresh.get_bytes("ns", &k, Selector::Latest).unwrap(), "{k}");
    }
}

/// Phase 1 closure (defect D1): a put that fails after it staged chunks (here: the segment it
/// filled could not be published) must not leave those chunks visible to later puts of the same
/// transaction. Before the fix, a later put deduplicated against the failed put's staged chunks,
/// the commit succeeded, and the acknowledged object referenced chunks no durable segment holds.
#[test]
fn a_failed_put_poisons_its_transaction_instead_of_publishing_dangling_chunks() {
    use nmm_core::fault::{self, Action, Rule};
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), small_cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut r = ChaCha8Rng::seed_from_u64(77);
    let mut big = vec![0u8; 700_000]; // incompressible: fills the 256 KiB segment target mid-put
    r.fill_bytes(&mut big);
    let mut t = s.begin().unwrap();
    let failed = fault::scoped(vec![Rule { point: "backend.put_file.before_rename".into(), nth: 1, action: Action::Eio }], || {
        t.put_bytes("ns", "a", &big, vec![])
    });
    assert!(failed.is_err(), "the injected publication fault must fail the put");
    // A later put of the same bytes in the same transaction, then commit.
    let later = t.put_bytes("ns", "b", &big, vec![]);
    let committed = match later {
        Ok(_) => t.commit().is_ok(),
        Err(_) => {
            drop(t);
            false
        }
    };
    if committed {
        // Whatever was acknowledged must read back byte-exact, now and after a reopen.
        assert_eq!(s.get_bytes("ns", "b", Selector::Latest).unwrap(), big, "acknowledged object unreadable in memory");
        drop(s);
        let s = Store::open_local(d.path()).expect("store must reopen after an acknowledged commit");
        assert_eq!(s.get_bytes("ns", "b", Selector::Latest).unwrap(), big, "acknowledged object unreadable after reopen");
        let rep = s.verify(true).unwrap();
        assert!(rep.errors.is_empty(), "{rep:?}");
    } else {
        // Poisoned: nothing was published and the store still accepts and verifies writes.
        assert_eq!(s.seq(), 0);
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "b", &big, vec![]).unwrap();
        t.commit().unwrap();
        assert_eq!(s.get_bytes("ns", "b", Selector::Latest).unwrap(), big);
        drop(s);
        let s = Store::open_local(d.path()).unwrap();
        assert_eq!(s.get_bytes("ns", "b", Selector::Latest).unwrap(), big);
        assert!(s.verify(true).unwrap().errors.is_empty());
    }
}
