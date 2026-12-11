//! Phase 1.4 regression tests for defects in `4355268` (Phase 1.3). This file uses only APIs that
//! exist in that commit. `bench/p14/baseline_regressions.sh` copies it into the baseline
//! worktree, where every test is expected to FAIL, and it passes here.

use nmm_core::store::{Store, StoreConfig};
use nmm_index::{Index, Query};
use std::path::{Path, PathBuf};

fn doc(topic: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("fn handler_{i}() {{ log(\"{topic} request {i} processed with token t{}\"); }}\n", i * 7919 % 10007));
    }
    s
}

fn store_with(d: &Path, rounds: usize, files: usize) -> Store {
    Store::init_local(d, StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d).unwrap();
    for r in 0..rounds {
        let mut t = s.begin().unwrap();
        for f in 0..files {
            let topic = if f % 2 == 0 { "alpha" } else { "beta" };
            t.put_bytes("a", &format!("f{f}.log"), doc(&format!("{topic} r{r}"), 300 + 7 * f).as_bytes(), vec![]).unwrap();
        }
        t.put_bytes("b", "small.log", doc(&format!("gamma r{r}"), 20).as_bytes(), vec![]).unwrap();
        t.commit().unwrap();
    }
    s
}

fn hits(ix: &Index, s: &Store, ns: &str, q: &str) -> Vec<(String, u64, u64, u32)> {
    let mut qq = Query::new(ns, q);
    qq.k = 20;
    qq.fetch = false;
    ix.search(s, &qq).unwrap().hits.into_iter().map(|h| (h.key, h.version, h.offset, h.also_in)).collect()
}

const QUERIES: [&str; 5] = ["alpha request", "beta processed token", "handler_17", "gamma r1", "t421 request"];

fn all_hits(ix: &Index, s: &Store) -> Vec<Vec<(String, u64, u64, u32)>> {
    QUERIES.iter().flat_map(|q| [hits(ix, s, "a", q), hits(ix, s, "b", q)]).collect()
}

fn ckpt_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("frags.") && (n.ends_with(".ckpt") || n.ends_with(".tmp"))))
        .collect();
    v.sort();
    v
}

/// `[baseline-fails]` F1. A second `Index` on the same directory (for example `nmm search`
/// running while `nmm serve` updates) opened a partition and truncated its side log to the
/// committed length. That destroyed records the writer had appended and fsynced but not yet
/// committed. When the writer then committed `log_len` = its end, the partition failed with
/// "side log shorter than committed". A non-writer must never modify the directory.
#[test]
fn non_writer_instance_never_truncates_an_in_flight_side_log() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 2, 6);
    let ixd = d.path().join("index");
    let writer = Index::open_or_create(&ixd).unwrap();
    writer.update(&s).unwrap();
    let want = all_hits(&writer, &s);
    // The writer's in-flight update: side-log records appended and fsynced, Tantivy not yet
    // committed. This is exactly the state between "after_log_sync" and "after_commit".
    let log = ixd.join("ns/a/frags.log");
    let committed = std::fs::metadata(&log).unwrap().len();
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        f.write_all(&[3u8; 17]).unwrap(); // one T_FRAG record (tag + 16-byte hash)
        f.sync_all().unwrap();
    }
    let other = Index::open_or_create(&ixd).unwrap();
    assert_eq!(all_hits(&other, &s), want, "the second instance must serve committed state");
    assert_eq!(std::fs::metadata(&log).unwrap().len(), committed + 17, "a non-writer instance truncated the writer's side log");
}

/// `[baseline-fails]` F1. A non-writer opening a partition without a usable checkpoint wrote
/// one, so two processes could publish into the same directory.
#[test]
fn non_writer_instance_never_writes_checkpoints() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 3, 10);
    let ixd = d.path().join("index");
    let mut writer = Index::open_or_create(&ixd).unwrap();
    writer.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: u64::MAX, max_tail: u64::MAX };
    writer.update(&s).unwrap();
    let ns = ixd.join("ns/a");
    let before = ckpt_files(&ns);
    let mut other = Index::open_or_create(&ixd).unwrap();
    other.ckpt_policy = nmm_index::CheckpointPolicy { min_tail: 0, max_tail: 0 }; // would checkpoint on open
    let _ = hits(&other, &s, "a", "alpha");
    assert_eq!(ckpt_files(&ns), before, "a non-writer instance wrote a checkpoint");
    drop(writer);
}

/// `[baseline-fails]` A crash between creating the temporary checkpoint and renaming it left
/// `frags.ckpt.<pid>.<n>.tmp` forever. That is unbounded disk growth across crashes.
#[test]
fn writer_removes_temporary_checkpoint_leftovers_after_a_crash() {
    let d = tempfile::tempdir().unwrap();
    let s = store_with(d.path(), 1, 4);
    let ixd = d.path().join("index");
    {
        let ix = Index::open_or_create(&ixd).unwrap();
        ix.update(&s).unwrap();
    }
    let leftover = ixd.join("ns/a/frags.ckpt.4242.7.tmp");
    std::fs::write(&leftover, b"partial checkpoint from a crashed writer").unwrap();
    let ix = Index::open_or_create(&ixd).unwrap();
    let _ = hits(&ix, &s, "a", "alpha");
    assert!(!leftover.exists(), "temporary checkpoint leftover was not cleaned up");
}

