//! Phase 1.2: randomized operation sequences checked against an independent reference model.
//!
//! The model is a plain map `(key) -> [(version, Option<bytes>, seq, ts)]` plus named snapshots
//! and pins; it knows nothing about chunks, segments, frames or manifests. After every operation
//! the store must agree with the model on every observable the retention contract guarantees:
//! - `Latest` of every key (compaction/GC never change it),
//! - `AsOfSeq(s)` of every key for every named snapshot and active pin `s`,
//! - any version the store still reports via `Version(v)` returns exactly the model's bytes,
//! - versions are strictly increasing per key and never reused,
//! - deep verify is clean; reopen (with and without checkpoint) preserves all of the above.
//! Seeds are deterministic; `NMM_MODEL_SEEDS` raises the number of sequences (default 64).
//!
//! Phase 1.5 (R-5): a failed commit no longer reopens the store. The same instance continues,
//! and its classified result (committed, aborted, indeterminate) must match the durable state.
//!
//! Phase 1 closure (S-T1) adds group commits (`Store::commit_group`, the `nmm serve` write path)
//! with 1-3 injected staging faults per group: failed operations must never be published and
//! must never affect the other operations of the group, live and after a reopen.
//!
//! Phase 1.4 (P0-C) adds fault-injected commits. About 1 in 6 transactions runs with an I/O
//! error (EIO or ENOSPC) injected at one named commit boundary (`nmm_core::fault`). The error
//! may come before or after the manifest is published. The test then reopens the store, as a
//! crashed or confused writer would, and treats the outcome as ambiguous: the commit either
//! happened completely (`seq` advanced; the model applies it) or not at all. `check` then proves
//! atomicity and that no acknowledged write was lost.

use nmm_core::chunker::ChunkParams;
use nmm_core::fault::{self, Action, Rule};
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_core::{CompactOptions, Error, GcOptions, MergeOptions, NsPolicy};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Debug)]
struct V {
    version: u64,
    data: Option<Vec<u8>>,
    seq: u64,
}

#[derive(Default)]
struct Model {
    keys: BTreeMap<String, Vec<V>>,
    snaps: BTreeMap<String, u64>,
    pins: Vec<(String, u64)>,
    seq: u64,
}

impl Model {
    fn latest(&self, k: &str) -> Option<&Vec<u8>> {
        self.keys.get(k)?.last()?.data.as_ref()
    }
    fn as_of(&self, k: &str, s: u64) -> Option<&Vec<u8>> {
        self.keys
            .get(k)?
            .iter()
            .rev()
            .find(|v| v.seq <= s)?
            .data
            .as_ref()
    }
    fn protected(&self) -> Vec<u64> {
        self.snaps
            .values()
            .copied()
            .chain(self.pins.iter().map(|p| p.1))
            .collect()
    }
}

fn blob(r: &mut ChaCha8Rng, pool: &mut Vec<Vec<u8>>) -> Vec<u8> {
    // Mix of fresh text, exact repeats (dedup) and edited repeats (partial dedup).
    let words = [
        "alpha ",
        "beta ",
        "agent ",
        "memory ",
        "tool_call ",
        "{\"step\": 3}\n",
        "error\n",
        "diff --git\n",
    ];
    match r.random_range(0..10) {
        0..=3 if !pool.is_empty() => pool[r.random_range(0..pool.len())].clone(),
        4..=5 if !pool.is_empty() => {
            let mut b = pool[r.random_range(0..pool.len())].clone();
            if !b.is_empty() {
                let at = r.random_range(0..b.len());
                b.splice(
                    at..at,
                    b"EDIT-"
                        .iter()
                        .copied()
                        .chain(r.random::<u32>().to_le_bytes()),
                );
            }
            b
        }
        _ => {
            let n = if r.random_bool(0.1) {
                r.random_range(0..64)
            } else {
                r.random_range(1_000..60_000)
            };
            let mut v = Vec::with_capacity(n);
            while v.len() < n {
                v.extend_from_slice(words[r.random_range(0..words.len())].as_bytes());
                if r.random_bool(0.05) {
                    v.extend_from_slice(&r.random::<u64>().to_le_bytes());
                }
            }
            v.truncate(n);
            pool.push(v.clone());
            v
        }
    }
}

fn check(s: &Store, m: &Model, ctx: &str) {
    for (k, vs) in &m.keys {
        let got = s.get_bytes("ns", k, Selector::Latest);
        match (m.latest(k), &got) {
            (Some(want), Ok(g)) => assert!(want == g, "{ctx}: Latest {k} differs"),
            (None, Err(Error::NotFound(_))) => {}
            (w, g) => panic!(
                "{ctx}: Latest {k}: model {:?} store {:?}",
                w.map(|x| x.len()),
                g.as_ref().map(|x| x.len())
            ),
        }
        for sq in m.protected() {
            let got = s.get_bytes("ns", k, Selector::AsOfSeq(sq));
            match (m.as_of(k, sq), &got) {
                (Some(want), Ok(g)) => assert!(want == g, "{ctx}: AsOfSeq({sq}) {k} differs"),
                (None, Err(Error::NotFound(_))) => {}
                (w, g) => panic!(
                    "{ctx}: AsOfSeq({sq}) {k}: model {:?} store {:?}",
                    w.map(|x| x.len()),
                    g.as_ref().map(|x| x.len())
                ),
            }
        }
        // Every version the store still has must be the model's exact bytes; versions increase.
        let sv = s.versions("ns", k);
        let mut last = 0;
        for o in &sv {
            assert!(o.version > last, "{ctx}: {k} versions not increasing");
            last = o.version;
            let mv = vs
                .iter()
                .find(|v| v.version == o.version)
                .unwrap_or_else(|| panic!("{ctx}: {k} v{} unknown to model", o.version));
            assert_eq!(
                o.deleted,
                mv.data.is_none(),
                "{ctx}: {k} v{} deleted flag",
                o.version
            );
            assert_eq!(o.seq, mv.seq, "{ctx}: {k} v{} seq", o.version);
            if let Some(d) = &mv.data {
                assert!(
                    &s.get_bytes("ns", k, Selector::Version(o.version)).unwrap() == d,
                    "{ctx}: {k} v{} bytes",
                    o.version
                );
            }
        }
    }
    for (name, sq) in &m.snaps {
        assert_eq!(s.snapshot_seq(name), Some(*sq), "{ctx}: snapshot {name}");
    }
}

static MERGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MERGED_SEGMENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// GC runs that an injected fault stopped part-way.
static SPLIT_MERGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STALE_GROUPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GC_FAULTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GROUPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GROUP_FAILED_OPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GROUP_RETRIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GROUP_PARTIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn run(seed: u64) {
    let d = tempfile::tempdir().unwrap();
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    let cfg = StoreConfig {
        chunk: ChunkParams {
            min: 512,
            avg: 2048,
            max: 8192,
        },
        segment_target: [16 << 10, 256 << 10, 64 << 20][r.random_range(0..3)],
        ..Default::default()
    };
    let seg_target = cfg.segment_target;
    Store::init_local(d.path(), cfg).unwrap();
    if r.random_bool(0.5) {
        Store::set_policy(
            d.path(),
            "ns",
            NsPolicy {
                group_bytes: Some([8 << 10, 64 << 10][r.random_range(0..2)]),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let mut s = Store::open_local_writer(d.path()).unwrap();
    let mut m = Model::default();
    let mut pool = Vec::new();
    let keys: Vec<String> = (0..6).map(|i| format!("dir{}/k{i}", i % 2)).collect();
    let mut nsnap = 0;
    for step in 0..60 {
        let ctx = format!("seed {seed} step {step}");
        match r.random_range(0..100) {
            47..=54 => {
                // Phase 1 closure (S-T1): a group commit (`Store::commit_group`, the `serve` write
                // path) of 1-6 operations, mostly with 1-3 staging faults: a new-chunk append or a
                // segment publication fails with EIO or ENOSPC, possibly in several operations.
                // Operations may repeat each other's content (overlap, full duplicates). A failed
                // operation is never published and must not affect any other; operations
                // reported Ok are published iff the commit is Ok, byte-for-byte, live and after
                // a reopen.
                let n_ops = r.random_range(1..=6);
                let mut owned: Vec<(String, Option<Vec<u8>>)> = Vec::new();
                for _ in 0..n_ops {
                    let k = keys[r.random_range(0..keys.len())].clone();
                    if r.random_range(0..8) == 0 && m.latest(&k).is_some() {
                        owned.push((k, None));
                    } else if r.random_bool(0.25) && owned.iter().any(|o| o.1.is_some()) {
                        let src = owned.iter().filter_map(|o| o.1.clone()).last().unwrap();
                        let mut b = src.clone();
                        if r.random_bool(0.5) && !b.is_empty() {
                            let i = r.random_range(0..b.len());
                            b[i] ^= 0x5a; // overlapping content: one chunk differs
                        }
                        owned.push((k, Some(b)));
                    } else {
                        owned.push((k, Some(blob(&mut r, &mut pool))));
                    }
                }
                let ops: Vec<nmm_core::GroupOp> = owned
                    .iter()
                    .map(|(k, v)| match v {
                        Some(b) => nmm_core::GroupOp::Put { ns: "ns", key: k, data: b, meta: vec![] },
                        None => nmm_core::GroupOp::Delete { ns: "ns", key: k },
                    })
                    .collect();
                let mut rules = Vec::new();
                if r.random_range(0..3) != 0 {
                    for _ in 0..r.random_range(1..=3) {
                        let (point, nth) = if r.random_bool(0.75) {
                            ("store.txn.stage_chunk", r.random_range(1..=40))
                        } else {
                            ("backend.put_file.before_rename", r.random_range(1..=3))
                        };
                        let action = if r.random_bool(0.5) { Action::Eio } else { Action::NoSpace };
                        rules.push(Rule { point: point.into(), nth, action });
                    }
                }
                let prev_seq = m.seq;
                let g = fault::scoped(rules.clone(), || s.commit_group(&ops, 4));
                let durable_seq = Store::open_local(d.path()).unwrap().seq();
                assert_eq!(s.seq(), durable_seq, "{ctx}: group: instance vs durable seq");
                {
                    use std::sync::atomic::Ordering::Relaxed;
                    let nf = g.ops.iter().filter(|o| o.is_err()).count() as u64;
                    GROUPS.fetch_add(1, Relaxed);
                    GROUP_FAILED_OPS.fetch_add(nf, Relaxed);
                    GROUP_RETRIES.fetch_add(g.attempts as u64 - 1, Relaxed);
                    if nf > 0 && g.commit.is_ok() && g.ops.iter().any(|o| o.is_ok()) {
                        GROUP_PARTIAL.fetch_add(1, Relaxed); // failed and published ops in one group
                    }
                }
                let ci_seq = match &g.commit {
                    Ok(ci) => ci.seq,
                    Err(Error::Io(_)) | Err(Error::Aborted(_)) => {
                        assert_eq!(durable_seq, prev_seq, "{ctx}: group reported unpublished but durable ({rules:?})");
                        check(&s, &m, &format!("{ctx} after failed group commit"));
                        continue;
                    }
                    Err(e) => panic!("{ctx}: group commit: unexpected outcome {e} ({rules:?})"),
                };
                let mut next: BTreeMap<String, u64> = BTreeMap::new();
                let mut changes: Vec<(String, Option<Vec<u8>>)> = Vec::new();
                for ((k, v), res) in owned.iter().zip(&g.ops) {
                    match (v, res) {
                        (_, Err(_)) => continue, // never published
                        (Some(b), Ok(nmm_core::GroupOk::Put(st))) => {
                            let first = !next.contains_key(k);
                            if first && m.latest(k) == Some(b) {
                                assert!(st.unchanged, "{ctx}: unchanged re-put not detected");
                                continue;
                            }
                        }
                        (None, Ok(nmm_core::GroupOk::Deleted(_))) => {}
                        (v, Ok(o)) => panic!("{ctx}: op/outcome mismatch {:?} {o:?}", v.as_ref().map(|x| x.len())),
                    }
                    let base = *next.get(k).unwrap_or(&m.keys.get(k).and_then(|x| x.last()).map(|x| x.version).unwrap_or(0));
                    next.insert(k.clone(), base + 1);
                    changes.push((k.clone(), v.clone()));
                }
                if changes.is_empty() {
                    m.seq = ci_seq;
                } else {
                    assert_eq!(ci_seq, prev_seq + 1, "{ctx}: group commit seq");
                    m.seq = ci_seq;
                    let mut ver: BTreeMap<String, u64> = BTreeMap::new();
                    for (k, v) in changes {
                        let e = m.keys.entry(k.clone()).or_default();
                        let base = *ver.get(&k).unwrap_or(&e.last().map(|x| x.version).unwrap_or(0));
                        ver.insert(k.clone(), base + 1);
                        e.push(V { version: base + 1, data: v, seq: ci_seq });
                    }
                }
                check(&s, &m, &format!("{ctx} after group commit ({rules:?})"));
                if !rules.is_empty() {
                    let fresh = Store::open_local(d.path()).unwrap();
                    check(&fresh, &m, &format!("{ctx} reopened after group commit ({rules:?})"));
                }
            }
            0..=46 => {
                // A transaction of 1-4 operations, committed via put_bytes/put_batch/delete/snapshot.
                let mut t = s.begin().unwrap();
                let mut staged: Vec<(String, Option<Vec<u8>>)> = Vec::new();
                let mut snap_name = None;
                let use_batch = r.random_bool(0.3);
                let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
                for _ in 0..r.random_range(1..=4) {
                    let k = keys[r.random_range(0..keys.len())].clone();
                    match r.random_range(0..10) {
                        0..=6 => {
                            let b = blob(&mut r, &mut pool);
                            if use_batch {
                                batch.retain(|(bk, _)| bk != &k);
                                batch.push((k.clone(), b.clone()));
                            } else {
                                t.put_bytes("ns", &k, &b, vec![]).unwrap();
                            }
                            staged.push((k, Some(b)));
                        }
                        7..=8 => {
                            let exists_in_txn = staged
                                .iter()
                                .rev()
                                .find(|(sk, _)| sk == &k)
                                .map(|x| x.1.is_some());
                            let exists = exists_in_txn.unwrap_or_else(|| m.latest(&k).is_some());
                            if exists && !use_batch {
                                t.delete("ns", &k).unwrap();
                                staged.push((k, None));
                            }
                        }
                        _ => {
                            if snap_name.is_none() {
                                nsnap += 1;
                                let n = format!("snap{nsnap}");
                                t.snapshot(&n).unwrap();
                                snap_name = Some(n);
                            }
                        }
                    }
                }
                if use_batch && !batch.is_empty() {
                    let items: Vec<nmm_core::BatchItem> = batch
                        .iter()
                        .map(|(k, b)| nmm_core::BatchItem {
                            key: k,
                            data: b,
                            meta: vec![],
                        })
                        .collect();
                    t.put_batch("ns", &items).unwrap();
                    staged.retain(|(_, v)| v.is_some());
                    staged = batch
                        .iter()
                        .map(|(k, b)| (k.clone(), Some(b.clone())))
                        .collect();
                }
                let was_empty = t.is_empty();
                let prev_seq = m.seq;
                const POINTS: [&str; 8] = [
                    "store.commit.before_manifest",
                    "backend.create_if_absent.before_sync",
                    "backend.create_if_absent.before_link",
                    "backend.create_if_absent.after_link",
                    "backend.create_if_absent.sync_dir",
                    "store.commit.after_manifest",
                    "backend.put_file.before_rename",
                    "backend.put_file.after_rename",
                ];
                let faulty = !was_empty && r.random_range(0..6) == 0;
                let ci_seq = if faulty {
                    let point = POINTS[r.random_range(0..POINTS.len())];
                    let action = if r.random_bool(0.5) {
                        Action::Eio
                    } else {
                        Action::NoSpace
                    };
                    let res = fault::scoped(
                        vec![Rule {
                            point: point.into(),
                            nth: 1,
                            action,
                        }],
                        || t.commit(),
                    );
                    // Phase 1.5 (R-5): the same instance keeps going; it is never reopened.
                    // Its classified result is checked against durable state read by an
                    // independent instance.
                    let durable_seq = Store::open_local(d.path()).unwrap().seq();
                    assert!(
                        durable_seq == prev_seq || durable_seq == prev_seq + 1,
                        "{ctx}: durable seq {durable_seq} after commit from {prev_seq} ({point})"
                    );
                    assert_eq!(s.seq(), durable_seq, "{ctx}: instance seq differs from durable seq ({point}, {res:?})");
                    assert_eq!(s.reconcile_stats().pending_seq, None, "{ctx}: local outcomes never stay pending");
                    match res {
                        // committed, possibly after reconciliation: must be durable
                        Ok(ci) => {
                            assert_eq!(ci.seq, durable_seq, "{ctx}: Ok but not durable ({point})");
                            ci.seq
                        }
                        // definitively not published
                        Err(Error::Aborted(_)) | Err(Error::Io(_)) => {
                            assert_eq!(durable_seq, prev_seq, "{ctx}: {point}: reported unpublished but durable");
                            check(&s, &m, &format!("{ctx} after failed commit at {point}"));
                            continue;
                        }
                        // published, durability unproven: the store follows the published state
                        Err(Error::Indeterminate(_)) if durable_seq == prev_seq + 1 => durable_seq,
                        Err(e) => panic!("{ctx}: {point}: unexpected outcome {e}"),
                    }
                } else {
                    t.commit().unwrap().seq
                };
                if was_empty {
                    continue;
                }
                // The store skips byte-identical re-puts of the latest version (idempotency); the
                // model mirrors that rule per key in commit order.
                let mut any = snap_name.is_some();
                let mut next: BTreeMap<String, u64> = BTreeMap::new();
                let mut changes = Vec::new();
                for (k, v) in staged {
                    let cur_latest = changes
                        .iter()
                        .rev()
                        .find(|(ck, _): &&(String, Option<Vec<u8>>)| ck == &k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| {
                            m.keys
                                .get(&k)
                                .and_then(|x| x.last())
                                .map(|x| x.data.clone())
                                .unwrap_or(None)
                        });
                    let first_in_txn = !next.contains_key(&k);
                    if first_in_txn
                        && v.is_some()
                        && cur_latest.as_ref() == v.as_ref()
                        && m.keys.get(&k).and_then(|x| x.last()).is_some()
                    {
                        continue; // unchanged
                    }
                    let base = *next.get(&k).unwrap_or(
                        &m.keys
                            .get(&k)
                            .and_then(|x| x.last())
                            .map(|x| x.version)
                            .unwrap_or(0),
                    );
                    next.insert(k.clone(), base + 1);
                    changes.push((k, v));
                    any = true;
                }
                if !any {
                    // Nothing visible changed, but the store may still have published a (no-op)
                    // manifest if it staged segments; follow its sequence number.
                    m.seq = ci_seq;
                    continue;
                }
                assert_eq!(ci_seq, prev_seq + 1, "{ctx}: commit seq");
                m.seq = ci_seq;
                let mut ver: BTreeMap<String, u64> = BTreeMap::new();
                for (k, v) in changes {
                    let e = m.keys.entry(k.clone()).or_default();
                    let base = *ver
                        .get(&k)
                        .unwrap_or(&e.last().map(|x| x.version).unwrap_or(0));
                    ver.insert(k.clone(), base + 1);
                    e.push(V {
                        version: base + 1,
                        data: v,
                        seq: ci_seq,
                    });
                }
                if let Some(n) = snap_name {
                    m.snaps.insert(n, prev_seq);
                }
            }
            65..=69 => {
                // Phase 1.5 (R-9): merge adjacent runs of small segments, sometimes under an
                // injected fault. Content never changes; only the segment layout does.
                // Phase 1.6: only valid options (min(target, max input) >= 2 x small bytes);
                // invalid ones are refused by `plan_merge`, which a separate test covers.
                let small_bytes = ([4u64 << 10, 64 << 10, 1 << 20, 64 << 20][r.random_range(0..4)]).min(seg_target / 2);
                let o = MergeOptions {
                    small_bytes,
                    fanout: [2, 3, 8][r.random_range(0..3)],
                    max_small: [0, 2, 16][r.random_range(0..3)],
                    max_input_bytes: [2 * small_bytes, 3 * small_bytes, u64::MAX][r.random_range(0..3)],
                    dry_run: r.random_bool(0.05),
                };
                if !o.dry_run && r.random_range(0..3) == 0 {
                    // Phase 1.6 (split-phase merge): plan, then let commits land before and after
                    // preparation, and sometimes a compaction that replaces the planned inputs.
                    // Publication must rebase onto the current manifest or drop stale groups.
                    let plan = s.plan_merge(&o).unwrap();
                    let mut fresh = |s: &Store, m: &mut Model, r: &mut ChaCha8Rng, pool: &mut Vec<Vec<u8>>| {
                        let k = format!("split/{}", m.seq);
                        let mut v = blob(r, pool);
                        v.extend_from_slice(k.as_bytes());
                        let mut t = s.begin().unwrap();
                        t.put_bytes("ns", &k, &v, vec![]).unwrap();
                        let seq = t.commit().unwrap().seq;
                        m.seq = seq;
                        m.keys.entry(k).or_default().push(V { version: 1, data: Some(v), seq });
                    };
                    if r.random_bool(0.7) {
                        fresh(&s, &mut m, &mut r, &mut pool);
                    }
                    if r.random_range(0..5) == 0 {
                        let rep = s.compact(&CompactOptions { keep_versions: None, keep_since_ms: None, prune_deleted: false, min_sparsity: 0.0, dry_run: false }).unwrap();
                        m.seq = rep.manifest_seq;
                    }
                    let prep = s.prepare_merge(plan).unwrap();
                    if r.random_bool(0.5) {
                        fresh(&s, &mut m, &mut r, &mut pool);
                    }
                    let prev = m.seq;
                    let rep = s.publish_merge(prep).unwrap();
                    let durable_seq = Store::open_local(d.path()).unwrap().seq();
                    assert_eq!(durable_seq, prev + (rep.groups > 0) as u64, "{ctx}: split merge {rep:?}");
                    assert_eq!(s.seq(), durable_seq, "{ctx}");
                    assert_eq!(s.stats().unwrap().segments, rep.segments_after, "{ctx}: {rep:?}");
                    SPLIT_MERGES.fetch_add(rep.groups, std::sync::atomic::Ordering::Relaxed);
                    STALE_GROUPS.fetch_add(rep.stale_groups, std::sync::atomic::Ordering::Relaxed);
                    m.seq = durable_seq;
                    check(&s, &m, &format!("{ctx} after split-phase merge"));
                    // Chunk locations installed without a rebuild must resolve to valid frames.
                    let v = s.verify(true).unwrap();
                    assert!(v.errors.is_empty(), "{ctx}: verify after split-phase merge: {:?}", v.errors);
                    continue;
                }
                const MPOINTS: [&str; 7] = [
                    "store.merge.before_upload",
                    "backend.put_file.before_rename",
                    "backend.put_file.after_rename",
                    "store.merge.before_manifest",
                    "backend.create_if_absent.before_link",
                    "backend.create_if_absent.after_link",
                    "store.commit.after_manifest",
                ];
                let prev = m.seq;
                let res = if r.random_range(0..4) == 0 {
                    let point = MPOINTS[r.random_range(0..MPOINTS.len())];
                    let action = if r.random_bool(0.5) { Action::Eio } else { Action::NoSpace };
                    fault::scoped(vec![Rule { point: point.into(), nth: 1, action }], || s.merge_segments(&o))
                } else {
                    s.merge_segments(&o)
                };
                let durable_seq = Store::open_local(d.path()).unwrap().seq();
                assert!(durable_seq == prev || durable_seq == prev + 1, "{ctx}: merge moved seq {prev} -> {durable_seq}");
                assert_eq!(s.seq(), durable_seq, "{ctx}: merge: instance vs durable seq ({res:?})");
                if let Ok(rep) = &res {
                    let merged = rep.groups > 0 && !rep.dry_run;
                    assert_eq!(durable_seq, prev + merged as u64, "{ctx}: {rep:?}");
                    if merged {
                        assert_eq!(s.stats().unwrap().segments, rep.segments_after, "{ctx}");
                        MERGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        MERGED_SEGMENTS.fetch_add(rep.segments_before - rep.segments_after, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                m.seq = durable_seq;
            }
            55..=64 => {
                let o = CompactOptions {
                    keep_versions: [Some(1), Some(2), Some(3), None][r.random_range(0..4)],
                    keep_since_ms: None,
                    prune_deleted: r.random_bool(0.5),
                    min_sparsity: [0.0, 0.25, 0.9][r.random_range(0..3)],
                    dry_run: r.random_bool(0.1),
                };
                let rep = s.compact(&o).unwrap();
                if !o.dry_run {
                    m.seq = rep.manifest_seq;
                }
                // Mirror retention conservatively: the model keeps everything, and `check` only
                // asserts contract observables plus "whatever the store kept is exact".
            }
            70..=77 => {
                let o = GcOptions {
                    grace: Duration::ZERO,
                    keep_manifests: 2,
                    // Phase 1.5: bounded reclamation must never delete a reachable object
                    max_deletes: [0, 1, 3][r.random_range(0..3)],
                    ..Default::default()
                };
                // Phase 1.5 (R9-4): a GC that fails part-way (ENOSPC or EIO at a delete, or while
                // writing the GC boundary) must leave every reachable object in place; `check`
                // below and the next GC run see the store it left.
                const GPOINTS: [&str; 3] = ["store.gc.delete_segment", "store.gc.delete_manifest", "backend.create_if_absent.before_link"];
                if r.random_range(0..4) == 0 {
                    let point = GPOINTS[r.random_range(0..GPOINTS.len())];
                    let action = if r.random_bool(0.5) { Action::Eio } else { Action::NoSpace };
                    let nth = r.random_range(1..4);
                    if fault::scoped(vec![Rule { point: point.into(), nth, action }], || s.gc(&o)).is_err() {
                        GC_FAULTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                } else {
                    s.gc(&o).unwrap();
                }
            }
            78..=83 => {
                if r.random_bool(0.5) {
                    s.checkpoint().unwrap();
                }
                drop(s);
                s = Store::open_local_writer(d.path()).unwrap();
            }
            84..=91 => {
                let p = s.pin_snapshot("model", None).unwrap();
                m.pins.push((p.id, p.seq));
            }
            _ => {
                if !m.pins.is_empty() {
                    let i = r.random_range(0..m.pins.len());
                    let (id, _) = m.pins.remove(i);
                    s.unpin(&id).unwrap();
                }
            }
        }
        assert_eq!(s.seq(), m.seq, "{ctx}: manifest seq");
        check(&s, &m, &ctx);
    }
    let v = s.verify(true).unwrap();
    assert!(v.errors.is_empty(), "seed {seed}: {:?}", v.errors);
    drop(s);
    let s = Store::open_local(d.path()).unwrap();
    check(&s, &m, &format!("seed {seed} final reopen"));
}

#[test]
fn random_operation_sequences_match_reference_model() {
    let n: u64 = std::env::var("NMM_MODEL_SEEDS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(64);
    let first: u64 = std::env::var("NMM_MODEL_FIRST_SEED")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    for seed in first..first + n {
        run(seed);
    }
    let (merges, merged) = (MERGES.load(std::sync::atomic::Ordering::Relaxed), MERGED_SEGMENTS.load(std::sync::atomic::Ordering::Relaxed));
    let gc_faulted = GC_FAULTED.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("model: seeds {first}..{}: {merges} published merges removed {merged} segments; {gc_faulted} GC runs stopped by a fault", first + n);
    let (split, stale) = (SPLIT_MERGES.load(std::sync::atomic::Ordering::Relaxed), STALE_GROUPS.load(std::sync::atomic::Ordering::Relaxed));
    eprintln!("model: {split} split-phase groups published, {stale} stale groups dropped");
    {
        use std::sync::atomic::Ordering::Relaxed;
        eprintln!(
            "model: {} group commits, {} failed operations, {} isolation retries, {} groups published with failed and successful operations",
            GROUPS.load(Relaxed), GROUP_FAILED_OPS.load(Relaxed), GROUP_RETRIES.load(Relaxed), GROUP_PARTIAL.load(Relaxed)
        );
    }
    assert!(n < 16 || merges > 0, "the model must exercise merges");
    assert!(n < 16 || split > 0, "the model must exercise split-phase merges");
}
