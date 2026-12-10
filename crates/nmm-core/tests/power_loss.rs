//! Deterministic simulated power-loss crash-consistency tests (Workstream E).
//!
//! Inspired by CrashMonkey & ACE (Mohan et al., OSDI 2018):
//! Replays every intermediate persistence boundary across multi-commit workloads, grouped frames,
//! checkpoints, compaction, and GC, injecting:
//!   1. Clean power cuts between operations (dropping all subsequent unsynced writes),
//!   2. Torn/truncated writes on the in-flight operation (partial sector flush),
//!   3. Reordered unsynced writes (later write reaches platter while earlier write is lost).
//!
//! Verifies on every generated crash image that:
//!   - Invariant D1: every acknowledged commit survives intact and byte-exact.
//!   - Invariant D2: unacknowledged commits are atomic (all-or-nothing).
//!   - `Store::open` + `verify(true)` succeeds with 0 errors.

use nmm_core::backend::{PlOp, PowerLossBackend};
use nmm_core::chunker::ChunkParams;
use nmm_core::store::{CompactOptions, GcOptions, NsPolicy, Selector, Store, StoreConfig};
use nmm_core::BatchItem;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use std::sync::Arc;
use std::time::Duration;

fn payload(seed: u64, n: usize) -> Vec<u8> {
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    let words = ["alpha ", "beta ", "gamma\n", "agent ", "trajectory ", "{\"step\":1}\n"];
    let mut v = Vec::with_capacity(n);
    while v.len() < n {
        v.extend_from_slice(words[r.random_range(0..words.len())].as_bytes());
    }
    v.truncate(n);
    v
}

fn cfg() -> StoreConfig {
    let mut c = StoreConfig {
        chunk: ChunkParams { min: 1024, avg: 4096, max: 16384 },
        segment_target: 64 << 10,
        ..Default::default()
    };
    c.features.push("group-frames".into());
    c.policies.insert("traj".into(), NsPolicy { group_bytes: Some(128 << 10), zstd_level: Some(3), ..Default::default() });
    c
}

#[test]
fn simulated_power_loss_across_every_barrier_and_torn_write() {
    let stage = tempfile::tempdir().unwrap();
    let pl = Arc::new(PowerLossBackend::new(stage.path()).unwrap());
    let s = Store::init(pl.clone(), cfg()).unwrap();
    let ops_after_init = pl.history().len();

    // Commit 1: two objects in default ns + snapshot
    let d1a = payload(1, 90_000);
    let d1b = payload(2, 40_000);
    {
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "a", &d1a, vec![]).unwrap();
        t.put_bytes("ns", "b", &d1b, vec![]).unwrap();
        t.commit().unwrap();
    }
    let ops_after_c1 = pl.history().len();

    // Commit 2: grouped frames batch + snapshot
    let g1 = payload(10, 35_000);
    let g2 = payload(11, 35_000);
    {
        let mut t = s.begin().unwrap();
        t.snapshot("snap1").unwrap();
        t.put_batch("traj", &[
            BatchItem { key: "t1/r1.jsonl", data: &g1, meta: vec![] },
            BatchItem { key: "t1/r2.jsonl", data: &g2, meta: vec![] },
        ]).unwrap();
        t.commit().unwrap();
    }
    let ops_after_c2 = pl.history().len();

    // Commit 3: overwrite "a" and checkpoint
    let d1a_v2 = payload(3, 80_000);
    {
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "a", &d1a_v2, vec![]).unwrap();
        t.commit().unwrap();
    }
    let ops_after_c3 = pl.history().len();
    s.checkpoint().unwrap();

    // Commit 4: retention-aware compaction (keep_versions=1, snap1 must survive!)
    s.compact(&CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
    let ops_after_c4 = pl.history().len();

    // GC after compaction
    s.gc(&GcOptions { grace: Duration::ZERO, keep_manifests: 2, ..Default::default() }).unwrap();
    let ops = pl.history();
    assert!(ops.len() > ops_after_c4);

    // Exhaustively test every crash point from after init through end of workload:
    // 1. Clean power cut at step n
    // 2. Torn write (truncated at 0, 17, half bytes) of op n
    let mut crash_images_verified = 0usize;
    for n in ops_after_init..=ops.len() {
        let tear_lens: Vec<Option<usize>> = if n < ops.len() {
            match &ops[n] {
                PlOp::Put { data, .. } | PlOp::CreateIfAbsent { data, won: true, .. } => {
                    vec![None, Some(0), Some(17.min(data.len())), Some(data.len() / 2)]
                }
                _ => vec![None],
            }
        } else {
            vec![None]
        };
        for torn in tear_lens {
            let img = PowerLossBackend::replay_crash_image(&ops, n, torn, false);
            let td = tempfile::tempdir().unwrap();
            let b = Arc::new(PowerLossBackend::from_snapshot(td.path(), img).unwrap());
            let recovered = Store::open(b).unwrap_or_else(|e| panic!("open failed at n={n} torn={torn:?}: {e}"));
            let rep = recovered.verify(true).unwrap();
            assert!(rep.errors.is_empty(), "verify errors at n={n} torn={torn:?}: {:?}", rep.errors);

            // Invariant D1: every commit whose barrier completed before n MUST be intact.
            if n >= ops_after_c1 {
                assert_eq!(recovered.get_bytes("ns", "b", Selector::Latest).unwrap(), d1b);
                if n < ops_after_c3 {
                    assert_eq!(recovered.get_bytes("ns", "a", Selector::Latest).unwrap(), d1a);
                }
            }
            if n >= ops_after_c2 {
                assert_eq!(recovered.get_bytes("traj", "t1/r1.jsonl", Selector::Latest).unwrap(), g1);
                assert_eq!(recovered.get_bytes("traj", "t1/r2.jsonl", Selector::Latest).unwrap(), g2);
                let s1 = recovered.snapshot_seq("snap1").unwrap();
                assert_eq!(recovered.get_bytes("ns", "a", Selector::AsOfSeq(s1)).unwrap(), d1a);
            }
            if n >= ops_after_c3 {
                assert_eq!(recovered.get_bytes("ns", "a", Selector::Latest).unwrap(), d1a_v2);
            }
            // Invariant D2: if commit 1 wasn't complete yet, neither a nor b may appear partially.
            if n < ops_after_c1 {
                let ha = recovered.head("ns", "a", Selector::Latest).is_ok();
                let hb = recovered.head("ns", "b", Selector::Latest).is_ok();
                assert_eq!(ha, hb, "partial commit 1 visible at n={n} torn={torn:?}");
            }
            crash_images_verified += 1;
        }
    }
    assert!(crash_images_verified >= 40, "expected >=40 crash images verified, got {crash_images_verified}");
}

#[test]
fn simulated_power_loss_reordered_manifest_without_segment_is_detected() {
    // Demonstrate what happens if a filesystem/disk violates fsync ordering (reordering a manifest
    // write ahead of its segment write): NMM MUST detect the missing segment loudly and NEVER
    // silently return corrupt or partial data.
    let stage = tempfile::tempdir().unwrap();
    let pl = Arc::new(PowerLossBackend::new(stage.path()).unwrap());
    let s = Store::init(pl.clone(), cfg()).unwrap();
    {
        let mut t = s.begin().unwrap();
        t.put_bytes("ns", "k", &payload(5, 20_000), vec![]).unwrap();
        t.commit().unwrap();
    }
    let ops = pl.history();
    // Skip the segment put (second-to-last op) while keeping the manifest create (last op).
    let img = PowerLossBackend::replay_crash_image(&ops, ops.len(), None, true);
    let td = tempfile::tempdir().unwrap();
    let b = Arc::new(PowerLossBackend::from_snapshot(td.path(), img).unwrap());
    assert!(Store::open(b).is_err(), "reordered manifest referencing missing segment must fail loudly on open");
}
