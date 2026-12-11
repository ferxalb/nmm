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
