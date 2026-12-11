//! Phase 1.4 (P0-C): seeded reference model for the derived index.
//!
//! The oracle is a fresh index built in one update from the current store. Random sequences
//! of the following operations run against the index under test:
//! - store commits (puts, deletes), compaction and GC;
//! - incremental index updates, with an I/O error injected at a random update or checkpoint
//!   boundary in about 1 of 4 updates, each followed by a retry;
//! - index reopen, cache shrinking to force eviction, and random checkpoint policies.
//!
//! After every converged update, the index must return the same *set* of visible hits as the
//! oracle for every probe query. Visible hits are `(key, version, offset, also_in)` with `k`
//! large enough to return everything. The comparison uses sets because the oracle has
//! different BM25 statistics, since it never saw compacted-away versions, and equal-score order
//! follows Tantivy document order (I-R1). Visibility, citations and deduplication (`also_in`)
//! must match exactly.
//!
//! `NMM_INDEX_MODEL_SEEDS` sets the number of seeds (default 24). `NMM_INDEX_MODEL_FIRST_SEED`
//! sets the first seed.

use nmm_core::fault::{self, Action, Rule};
use nmm_core::store::{Store, StoreConfig};
use nmm_core::{CompactOptions, GcOptions};
use nmm_index::{CheckpointPolicy, Index, IndexOptions, Query};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use std::path::Path;
use std::time::Duration;

const WORDS: [&str; 12] = [
    "alpha", "beta", "gamma", "delta", "agent", "memory", "tool", "error", "patch", "diff",
    "token", "trace",
];
const POINTS: [&str; 7] = [
    "index.update.before_log_sync",
    "index.update.after_log_sync",
    "index.update.after_commit",
    "index.ckpt.create",
    "index.ckpt.before_sync",
    "index.ckpt.before_rename",
    "index.ckpt.after_rename",
];

fn blob(r: &mut ChaCha8Rng, pool: &mut Vec<String>) -> String {
    if !pool.is_empty() && r.random_bool(0.3) {
        return pool[r.random_range(0..pool.len())].clone(); // exact duplicate content
    }
    let mut s = String::new();
    for line in 0..r.random_range(5..120) {
        let n = r.random_range(2..9);
        let ws: Vec<&str> = (0..n)
            .map(|_| WORDS[r.random_range(0..WORDS.len())])
            .collect();
        s.push_str(&format!("{line}: {}\n", ws.join(" ")));
    }
    pool.push(s.clone());
    s
}

type HitSet = Vec<Vec<(String, u64, u64, u32)>>;

fn probe(ix: &Index, s: &Store) -> HitSet {
    let mut out = Vec::new();
    for ns in ["n1", "n2"] {
        for q in [
            "alpha",
            "beta gamma",
            "agent memory tool",
            "trace",
            "error patch diff",
        ] {
            let mut qq = Query::new(ns, q);
            qq.k = 1000;
            qq.fetch = false;
            let mut h: Vec<_> = ix
                .search(s, &qq)
                .unwrap()
                .hits
                .into_iter()
                .map(|h| (h.key, h.version, h.offset, h.also_in))
                .collect();
            h.sort();
            out.push(h);
        }
    }
    out
}

fn oracle(s: &Store) -> HitSet {
    let d = tempfile::tempdir().unwrap();
    let ix = Index::open_or_create(d.path()).unwrap();
    ix.update(s).unwrap();
    probe(&ix, s)
}

fn open_ix(dir: &Path, r: &mut ChaCha8Rng) -> Index {
    let mut ix = Index::open_with(
        dir,
        IndexOptions {
            max_open: Some(r.random_range(1..4)),
            ..Default::default()
        },
    )
    .unwrap();
    ix.ckpt_policy = match r.random_range(0..3) {
        0 => CheckpointPolicy {
            min_tail: 0,
            max_tail: 0,
        },
        1 => CheckpointPolicy {
            min_tail: 1 << 10,
            max_tail: 16 << 10,
        },
        _ => CheckpointPolicy {
            min_tail: u64::MAX,
            max_tail: u64::MAX,
        },
    };
    ix.threads = 1;
    ix
}

fn run(seed: u64) {
    let d = tempfile::tempdir().unwrap();
    let mut r = ChaCha8Rng::seed_from_u64(seed);
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    let ixd = d.path().join("index");
    let mut ix = open_ix(&ixd, &mut r);
    let mut pool = Vec::new();
    for step in 0..16 {
        let ctx = format!("seed {seed} step {step}");
        match r.random_range(0..10) {
            0..=6 => {
                let mut t = s.begin().unwrap();
                for _ in 0..r.random_range(1..5) {
                    let ns = if r.random_bool(0.6) { "n1" } else { "n2" };
                    let k = format!("k{}", r.random_range(0..6));
                    if r.random_range(0..8) == 0 {
                        let _ = t.delete(ns, &k);
                    } else {
                        t.put_bytes(ns, &k, blob(&mut r, &mut pool).as_bytes(), vec![])
                            .unwrap();
                    }
                }
                t.commit().unwrap();
            }
            7 => {
                let o = CompactOptions {
                    keep_versions: Some(r.random_range(1..3)),
                    prune_deleted: r.random_bool(0.5),
                    ..Default::default()
                };
                s.compact(&o).unwrap();
                s.gc(&GcOptions {
                    grace: Duration::ZERO,
                    keep_manifests: 2,
                    ..Default::default()
                })
                .unwrap();
            }
            8 => {
                drop(ix);
                ix = open_ix(&ixd, &mut r);
            }
            _ => ix.set_max_open_ns(1),
        }
        // index update, possibly faulted, then retried until it converges
        if r.random_range(0..4) == 0 {
            let point = POINTS[r.random_range(0..POINTS.len())];
            let action = if r.random_bool(0.5) {
                Action::Eio
            } else {
                Action::NoSpace
            };
            let _ = fault::scoped(
                vec![Rule {
                    point: point.into(),
                    nth: 1,
                    action,
                }],
                || ix.update(&s),
            );
            if r.random_bool(0.5) {
                drop(ix);
                ix = open_ix(&ixd, &mut r);
            }
        }
        ix.update(&s)
            .unwrap_or_else(|e| panic!("{ctx}: retry after fault did not converge: {e}"));
        assert_eq!(ix.indexed_seq(), s.seq(), "{ctx}: index not caught up");
        assert_eq!(
            probe(&ix, &s),
            oracle(&s),
            "{ctx}: index differs from a fresh rebuild"
        );
        assert!(
            ix.verify_checkpoints().unwrap().is_empty(),
            "{ctx}: checkpoint body checksum"
        );
    }
}

#[test]
fn index_matches_fresh_rebuild_under_faults_reopen_and_eviction() {
    let n: u64 = std::env::var("NMM_INDEX_MODEL_SEEDS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(24);
    let first: u64 = std::env::var("NMM_INDEX_MODEL_FIRST_SEED")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    for seed in first..first + n {
        run(seed);
    }
}
