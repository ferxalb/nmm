//! Phase 1.2 audit regressions: each test pins down a defect found while auditing Phase 1.1.
//! They are written against the public API and must fail on the Phase 1.1 baseline (0632def)
//! for the reason stated in their doc comment.

use nmm_core::chunker::ChunkParams;
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_core::{CompactOptions, Error, GcOptions};
use std::time::Duration;

fn cfg() -> StoreConfig {
    StoreConfig { chunk: ChunkParams { min: 1024, avg: 4096, max: 16384 }, segment_target: 256 << 10, ..Default::default() }
}

fn text(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let words = ["alpha ", "beta ", "gamma ", "delta\n", "agent ", "memory ", "store ", "{\"k\": 1}\n"];
    let mut v = Vec::with_capacity(n);
    while v.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(words[(x % words.len() as u64) as usize].as_bytes());
    }
    v.truncate(n);
    v
}

/// A1: `compact(prune_deleted, keep_versions >= 2)` dropped the trailing tombstone but kept
/// earlier versions, so a deleted key became visible again (resurrection).
#[test]
fn prune_deleted_never_resurrects_a_deleted_key() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    for i in 0..3 {
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "k", &text(i, 20_000), vec![]).unwrap();
        t.commit().unwrap();
    }
    let mut t = s.begin().unwrap();
    t.delete("ns", "k").unwrap();
    t.commit().unwrap();
    assert!(matches!(s.head("ns", "k", Selector::Latest), Err(Error::NotFound(_))));
    s.compact(&CompactOptions { keep_versions: Some(2), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
    assert!(matches!(s.head("ns", "k", Selector::Latest), Err(Error::NotFound(_))), "deleted key resurrected by compaction");
    drop(s);
    let s = Store::open_local(d.path()).unwrap();
    assert!(matches!(s.head("ns", "k", Selector::Latest), Err(Error::NotFound(_))), "deleted key resurrected after reopen");
}

/// A2: pruning a deleted key entirely reset its version counter, so the next put reused `v1`.
/// References (`nmm://ns/key?v=1`) and index occurrences keyed by version then denote different
/// bytes. Versions must stay monotonic per key across compaction.
#[test]
fn versions_stay_monotonic_after_prune_deleted() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k", &text(1, 10_000), vec![]).unwrap();
    t.commit().unwrap();
    let mut t = s.begin().unwrap();
    t.delete("ns", "k").unwrap();
    t.commit().unwrap();
    s.compact(&CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
    let mut t = s.begin().unwrap();
    let p = t.put_bytes("ns", "k", &text(2, 10_000), vec![]).unwrap();
    t.commit().unwrap();
    assert!(p.version > 2, "version reused after compaction: got v{}", p.version);
}

/// A3: a transaction open across an in-process compaction deduplicated against a chunk that the
/// compaction then dropped. `commit` built its manifest from the *post-compaction* state and
/// published a manifest referencing a missing chunk: the commit panicked after publication and
/// the store could no longer be opened. It must instead fail with `Conflict` before publishing.
#[test]
fn commit_across_compaction_never_publishes_dangling_chunks() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let old = text(7, 60_000);
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "a", &old, vec![]).unwrap();
    t.commit().unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "a", &text(8, 60_000), vec![]).unwrap();
    t.commit().unwrap();
    // Open a txn that dedups every chunk of `old` (now only referenced by the superseded v1).
    let mut tx = s.begin().unwrap();
    let st = tx.put_bytes("ns", "b", &old, vec![]).unwrap();
    assert_eq!(st.new_chunks, 0, "test precondition: all chunks deduplicated");
    s.compact(&CompactOptions { keep_versions: Some(1), min_sparsity: 0.0, ..Default::default() }).unwrap();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tx.commit()));
    match r {
        Ok(Err(Error::Conflict(_))) => {}
        Ok(Ok(_)) => {
            // Acceptable only if the data really is readable.
            assert_eq!(s.get_bytes("ns", "b", Selector::Latest).unwrap(), old);
        }
        Ok(Err(e)) => panic!("unexpected error {e}"),
        Err(_) => panic!("commit panicked after compaction"),
    }
    drop(s);
    let s = Store::open_local(d.path()).expect("store must remain openable");
    assert!(s.verify(false).unwrap().errors.is_empty());
}

/// A4: GC measured an orphan's age from the segment file's mtime, not from when it stopped being
/// referenced. Right after a compaction, every superseded (old) segment was deleted at once, so a
/// reader that had loaded the previous manifest moments earlier failed with NotFound. A segment
/// must stay until the last manifest referencing it has been superseded for at least `grace`.
#[test]
fn gc_grace_counts_from_supersession_not_segment_age() {
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), cfg()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    for i in 0..4 {
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "k", &text(100 + i, 50_000), vec![]).unwrap();
        t.commit().unwrap();
    }
    let reader = Store::open_local(d.path()).unwrap();
    let o = reader.head("ns", "k", Selector::Latest).unwrap();
    let want = text(103, 50_000);
    std::thread::sleep(Duration::from_millis(400)); // segments are now older than the grace below
    s.compact(&CompactOptions { keep_versions: Some(1), min_sparsity: 0.0, ..Default::default() }).unwrap();
    let grace = Duration::from_millis(300);
    s.gc(&GcOptions { grace, keep_manifests: 2, ..Default::default() }).unwrap();
    let mut got = Vec::new();
    reader.read_to(&o, &mut got).expect("reader of the just-superseded manifest must still read");
    assert_eq!(got, want);
    // Once the old manifest has been superseded for longer than `grace`, space is reclaimed.
    std::thread::sleep(Duration::from_millis(400));
    let r = s.gc(&GcOptions { grace, keep_manifests: 2, ..Default::default() }).unwrap();
    assert!(r.orphan_segments_deleted > 0, "{r:?}");
    assert!(s.verify(true).unwrap().errors.is_empty());
}

/// D: compaction and GC interrupted at every mutating backend operation (and by disk exhaustion)
/// leave a store whose latest state and every snapshot reconstruct exactly, with a clean deep
/// verify, and a later uninterrupted compaction/GC still succeeds.
#[test]
fn interrupted_compaction_and_gc_at_every_io_boundary() {
    use nmm_core::backend::{Backend, FaultBackend, LocalBackend};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    let build = |d: &std::path::Path| {
        Store::init_local(d, cfg()).unwrap();
        let s = Store::open_local_writer(d).unwrap();
        for i in 0..6u64 {
            let mut t = s.begin().unwrap();
            t.put_bytes("ns", "a", &text(500 + i, 120_000), vec![]).unwrap();
            t.put_bytes("ns", &format!("b{}", i % 3), &text(600 + i, 40_000), vec![]).unwrap();
            if i == 2 {
                t.snapshot("s2").unwrap();
            }
            t.commit().unwrap();
        }
        let mut t = s.begin().unwrap();
        t.delete("ns", "b0").unwrap();
        t.commit().unwrap();
    };
    let expect = |s: &Store, ctx: &str| {
        assert_eq!(s.get_bytes("ns", "a", Selector::Latest).unwrap(), text(505, 120_000), "{ctx}");
        assert!(s.head("ns", "b0", Selector::Latest).is_err(), "{ctx}: b0 resurrected");
        let snap = s.snapshot_seq("s2").unwrap();
        assert_eq!(s.get_bytes("ns", "a", Selector::AsOfSeq(snap)).unwrap(), text(501, 120_000), "{ctx}: snapshot");
        assert!(s.verify(true).unwrap().errors.is_empty(), "{ctx}: verify");
    };
    let mut completed = false;
    for fail_at in 0..64 {
        let d = tempfile::tempdir().unwrap();
        build(d.path());
        let fb = Arc::new(FaultBackend::new(LocalBackend::open(d.path()).unwrap()));
        let s = Store::open(fb.clone() as Arc<dyn Backend>).unwrap();
        fb.fail_after_ops.store(fail_at, Ordering::SeqCst);
        let r1 = s.compact(&CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() });
        let r2 = s.gc(&GcOptions { grace: Duration::ZERO, keep_manifests: 2, ..Default::default() });
        drop(s);
        let ctx = format!("fail_at={fail_at} compact={} gc={}", r1.is_ok(), r2.is_ok());
        let s = Store::open_local_writer(d.path()).unwrap();
        expect(&s, &ctx);
        // Recovery: an uninterrupted pass converges.
        s.compact(&CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
        s.gc(&GcOptions { grace: Duration::ZERO, keep_manifests: 2, ..Default::default() }).unwrap();
        expect(&s, &format!("{ctx} after recovery"));
        if r1.is_ok() && r2.is_ok() {
            completed = true;
            break;
        }
    }
    assert!(completed, "never ran to completion: raise the fail_at range");
    // Disk exhaustion during compaction.
    for space in [0i64, 4 << 10, 64 << 10, 256 << 10] {
        let d = tempfile::tempdir().unwrap();
        build(d.path());
        let fb = Arc::new(FaultBackend::new(LocalBackend::open(d.path()).unwrap()));
        let s = Store::open(fb.clone() as Arc<dyn Backend>).unwrap();
        fb.space_left.store(space, Ordering::SeqCst);
        let _ = s.compact(&CompactOptions { keep_versions: Some(1), min_sparsity: 0.0, ..Default::default() });
        drop(s);
        expect(&Store::open_local(d.path()).unwrap(), &format!("enospc {space}"));
    }
}

/// Phase 1.2 fetch path: `read_fragment` returns exactly `read_range`'s bytes for every codec
/// (raw, zstd, grouped frames) and every range shape (inside one chunk, spanning chunks, at frame
/// boundaries); a wrong expected hash falls back to whole-chunk verification (still exact bytes);
/// a corrupt frame is an error, never wrong bytes.
#[test]
fn read_fragment_is_exact_and_verified_for_every_codec() {
    use nmm_core::NsPolicy;
    for grouped in [false, true] {
        let d = tempfile::tempdir().unwrap();
        Store::init_local(d.path(), cfg()).unwrap();
        if grouped {
            Store::set_policy(d.path(), "ns", NsPolicy { group_bytes: Some(256 << 10), ..Default::default() }).unwrap();
        }
        let s = Store::open_local_writer(d.path()).unwrap();
        let mut rnd = vec![0u8; 40_000];
        let mut x = 99u64;
        for b in rnd.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        let objs: Vec<(String, Vec<u8>)> = vec![("d/text".into(), text(1, 200_000)), ("d/rand".into(), rnd), ("d/text2".into(), text(2, 90_000))];
        let mut t = s.begin().unwrap();
        let items: Vec<nmm_core::BatchItem> = objs.iter().map(|(k, v)| nmm_core::BatchItem { key: k, data: v, meta: vec![] }).collect();
        t.put_batch("ns", &items).unwrap();
        t.commit().unwrap();
        let mut x = 7u64;
        for (k, v) in &objs {
            let o = s.head("ns", k, Selector::Latest).unwrap();
            let mut ranges: Vec<(u64, u64)> = vec![(0, 1), (0, 2048), (v.len() as u64 - 1, 1), (v.len() as u64 - 900, 900)];
            for c in o.starts.iter().skip(1) {
                ranges.push((c - 1, 2)); // straddles a chunk boundary
                ranges.push((*c, 1500));
            }
            for _ in 0..40 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let off = x % v.len() as u64;
                ranges.push((off, 1 + x % 4096));
            }
            for (off, len) in ranges {
                let want = s.read_range(&o, off, len).unwrap();
                let h: [u8; 16] = blake3::hash(&want).as_bytes()[..16].try_into().unwrap();
                assert_eq!(s.read_fragment(&o, off, len, &h).unwrap(), want, "grouped={grouped} {k} {off}+{len}");
                assert_eq!(s.read_fragment(&o, off, len, &[0u8; 16]).unwrap(), want, "fallback path");
            }
        }
        // Corrupt one byte inside a compressed frame: errors (via fallback verification), never wrong bytes.
        drop(s);
        let seg = std::fs::read_dir(d.path().join("seg")).unwrap().next().unwrap().unwrap().path();
        let mut b = std::fs::read(&seg).unwrap();
        b[20] ^= 0x40;
        std::fs::write(&seg, &b).unwrap();
        let s = Store::open_local(d.path()).unwrap();
        let o = s.head("ns", "d/text", Selector::Latest).unwrap();
        let want = text(1, 200_000);
        for off in [0u64, 10, 100] {
            let h: [u8; 16] = blake3::hash(&want[off as usize..off as usize + 64]).as_bytes()[..16].try_into().unwrap();
            match s.read_fragment(&o, off, 64, &h) {
                Ok(got) => assert_eq!(got, &want[off as usize..off as usize + 64], "grouped={grouped}: wrong bytes returned"),
                Err(_) => {}
            }
        }
    }
}

/// B-C1: compaction re-packs the live members of a partially-live group frame (and re-encodes
/// single survivors) with the *store default* zstd level instead of the namespace policy's level,
/// so a grouped high-level namespace silently lost compression after `compact` (measured on 400
/// real trajectory directories: 16.76 MiB after compaction vs 13.93 MiB for a fresh store of the
/// survivors). The compacted store must be about as small as a fresh store of the survivors.
#[test]
fn compaction_repack_keeps_the_namespace_compression_level() {
    use nmm_core::{BatchItem, NsPolicy};
    let policy = || NsPolicy { zstd_level: Some(19), group_bytes: Some(2 << 20), ..Default::default() };
    // Store default level 1: its 512 KiB window cannot see matches 600 KB back; level 19's can.
    let base = StoreConfig { zstd_level: 1, ..cfg() };
    let rnd = |seed: u64, n: usize| -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; b'a' + (x % 26) as u8 }).collect()
    };
    // pair k: `a` = 600 KB of random letters, `b` = `a` with one byte changed every 2 KB (no
    // shared chunks, so no dedup, but long matches 600 KB back); `c` = small filler, deleted later.
    let file = |k: u64, which: char| -> Vec<u8> {
        let mut a = rnd(k + 1, 600_000);
        match which {
            'a' => a,
            'b' => {
                for j in (0..a.len()).step_by(2048) {
                    a[j] = b'#';
                }
                a
            }
            _ => rnd(1_000 + k, 30_000),
        }
    };
    let keys: Vec<(String, u64, char)> = (0..3u64).flat_map(|k| ['a', 'b', 'c'].map(|w| (format!("run/p{k}{w}"), k, w))).collect();
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), base.clone()).unwrap();
    Store::set_policy(d.path(), "t", policy()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    // put_batch is the path that forms group frames (streaming `put` never groups).
    let datas: Vec<Vec<u8>> = keys.iter().map(|(_, k, w)| file(*k, *w)).collect();
    let mut t = s.begin().unwrap();
    t.put_batch("t", &keys.iter().zip(&datas).map(|((key, _, _), d)| BatchItem { key, data: d, meta: vec![] }).collect::<Vec<_>>()).unwrap();
    t.commit().unwrap();
    let mut t = s.begin().unwrap();
    for (key, _, w) in &keys {
        if *w == 'c' {
            t.delete("t", key).unwrap();
        }
    }
    t.commit().unwrap();
    let rep = s.compact(&CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
    assert!(rep.segments_rewritten > 0);
    let compacted = s.stats().unwrap().physical_bytes;
    for (key, k, w) in &keys {
        if *w != 'c' {
            assert_eq!(s.get_bytes("t", key, Selector::Latest).unwrap(), file(*k, *w));
        }
    }
    let f = tempfile::tempdir().unwrap();
    Store::init_local(f.path(), base).unwrap();
    Store::set_policy(f.path(), "t", policy()).unwrap();
    let s2 = Store::open_local_writer(f.path()).unwrap();
    let mut t = s2.begin().unwrap();
    t.put_batch("t", &keys.iter().zip(&datas).filter(|((_, _, w), _)| *w != 'c').map(|((key, _, _), d)| BatchItem { key, data: d, meta: vec![] }).collect::<Vec<_>>()).unwrap();
    t.commit().unwrap();
    let fresh = s2.stats().unwrap().physical_bytes;
    assert!((compacted as f64) <= fresh as f64 * 1.10, "compacted {compacted} B vs fresh {fresh} B: repack lost the namespace level");
}

#[test]
fn read_fragment_raw_subrange_and_group_coalescing_minimize_read_bytes() {
    use nmm_core::backend::{Backend, LocalBackend};
    use nmm_core::{BatchItem, NsPolicy};
    use std::sync::Arc;
    // 1. Raw (incompressible) chunk: reading a 128-byte fragment must read only 128 bytes from the backend.
    let d_raw = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.chunk = ChunkParams { min: 16 << 10, avg: 64 << 10, max: 256 << 10 };
    Store::init_local(d_raw.path(), c.clone()).unwrap();
    let b_raw = Arc::new(LocalBackend::open(d_raw.path()).unwrap());
    let s_raw = Store::open(b_raw.clone()).unwrap();
    let mut rnd = vec![0u8; 180_000];
    let mut x = 0x517c_c1b7_2722_0a95u64;
    for b in &mut rnd {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = (x >> 56) as u8;
    }
    let mut t = s_raw.begin().unwrap();
    t.put_bytes("ns", "rnd", &rnd, vec![]).unwrap();
    t.commit().unwrap();
    let o = s_raw.head("ns", "rnd", Selector::Latest).unwrap();
    let off = 10_000u64;
    let len = 128u64;
    let want = &rnd[off as usize..(off + len) as usize];
    let h: [u8; 16] = blake3::hash(want).as_bytes()[..16].try_into().unwrap();
    let io0 = b_raw.io_stats();
    let got = s_raw.read_fragment(&o, off, len, &h).unwrap();
    let io1 = b_raw.io_stats();
    assert_eq!(got, want);
    assert_eq!(io1.read_bytes - io0.read_bytes, len, "raw fragment read should only read {len} bytes");
    assert_eq!(io1.read_ops - io0.read_ops, 1);

    // 2. ZstdGroup: a fragment straddling a chunk boundary inside one group must read the group frame once.
    let d_grp = tempfile::tempdir().unwrap();
    Store::init_local(d_grp.path(), c).unwrap();
    Store::set_policy(d_grp.path(), "ns", NsPolicy { group_bytes: Some(2 << 20), ..Default::default() }).unwrap();
    let b_grp = Arc::new(LocalBackend::open(d_grp.path()).unwrap());
    let s_grp = Store::open(b_grp.clone()).unwrap();
    let doc = text(77, 180_000);
    let mut t = s_grp.begin().unwrap();
    t.put_batch("ns", &[BatchItem { key: "d/doc", data: &doc, meta: vec![] }]).unwrap();
    t.commit().unwrap();
    let og = s_grp.head("ns", "d/doc", Selector::Latest).unwrap();
    assert!(og.chunks.len() >= 2, "need at least 2 chunks to straddle boundary");
    let bnd = og.starts[1];
    let goff = bnd - 64;
    let glen = 128u64;
    let gwant = &doc[goff as usize..(goff + glen) as usize];
    let gh: [u8; 16] = blake3::hash(gwant).as_bytes()[..16].try_into().unwrap();
    let gio0 = b_grp.io_stats();
    let ggot = s_grp.read_fragment(&og, goff, glen, &gh).unwrap();
    let gio1 = b_grp.io_stats();
    assert_eq!(ggot, gwant);
    assert_eq!(gio1.read_ops - gio0.read_ops, 1, "straddling grouped fragment must coalesce into 1 read");
}
