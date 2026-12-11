//! Phase 1.5 (R-5): ambiguous commit outcomes are reconciled on the same `Store` instance.
//!
//! Before Phase 1.5, an error at or after the manifest publication attempt left the in-memory
//! state behind the durable state. Every later commit on that instance then conflicted on
//! `manifest/<seq+1>` until the process reopened the store (Phase 1.4 risk R-5, AUDIT O2).
//!
//! `same_store_commits_again_after_an_ambiguous_commit_error` uses only APIs that exist on the
//! Phase 1.4 baseline (`e8eeafa`), so it can be run there: it fails at the points after
//! publication. The other tests check the Phase 1.5 outcome classes.

use nmm_core::fault::{self, Action, Rule};
use nmm_core::store::{Selector, Store, StoreConfig};
use std::path::Path;

const POINTS: [&str; 6] = [
    "store.commit.before_manifest",
    "backend.create_if_absent.before_sync",
    "backend.create_if_absent.before_link",
    "backend.create_if_absent.after_link",
    "store.commit.after_manifest",
    "backend.put_file.after_rename",
];

fn fresh(dir: &Path) -> Store {
    Store::init_local(dir, StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(dir).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "base", b"base v1", vec![]).unwrap();
    t.commit().unwrap();
    s
}

/// Durable truth, read by an independent read-only instance.
fn durable(dir: &Path, key: &str) -> Option<Vec<u8>> {
    let r = Store::open_local(dir).unwrap();
    r.get_bytes("ns", key, Selector::Latest).ok()
}

#[test]
fn same_store_commits_again_after_an_ambiguous_commit_error() {
    for point in POINTS {
        for action in [Action::Eio, Action::NoSpace] {
            let d = tempfile::tempdir().unwrap();
            let s = fresh(d.path());
            let mut t = s.begin().unwrap();
            t.put_bytes("ns", "k", b"ambiguous write", vec![]).unwrap();
            let res = fault::scoped(
                vec![Rule {
                    point: point.into(),
                    nth: 1,
                    action,
                }],
                || t.commit(),
            );
            let ctx = format!("{point} {action:?}");
            // Phase 1.5 may resolve a fault after publication as committed (Ok). Either way the
            // reported outcome may never claim success for a write that is not durable.
            if res.is_ok() {
                assert_eq!(
                    durable(d.path(), "k").as_deref(),
                    Some(&b"ambiguous write"[..]),
                    "{ctx}: Ok but not durable"
                );
            }
            // The same instance must be able to commit again, without a reopen.
            let mut t = s.begin().unwrap();
            t.put_bytes("ns", "after", b"next write", vec![]).unwrap();
            let ci = t
                .commit()
                .unwrap_or_else(|e| panic!("{ctx}: next commit on the same instance failed: {e}"));
            assert_eq!(ci.seq, s.seq(), "{ctx}");
            // The instance's view equals durable state.
            let disk = durable(d.path(), "k");
            let mine = s.get_bytes("ns", "k", Selector::Latest).ok();
            assert_eq!(
                mine, disk,
                "{ctx}: instance and disk disagree on the ambiguous key"
            );
            assert_eq!(
                durable(d.path(), "after").as_deref(),
                Some(&b"next write"[..]),
                "{ctx}"
            );
            let r = Store::open_local(d.path()).unwrap();
            assert_eq!(
                r.seq(),
                s.seq(),
                "{ctx}: instance seq differs from durable seq"
            );
            assert!(r.verify(true).unwrap().errors.is_empty(), "{ctx}");
        }
    }
}

// ---------------------------------------------------------------- Phase 1.5 outcome classes

use nmm_core::Error;
use nmm_core::backend::{Backend, IoStats, LocalBackend};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Expected class of the first commit's result for a fault at `point`.
fn expected(point: &str) -> &'static str {
    match point {
        // before the publication attempt: an ordinary error, nothing published
        "store.commit.before_manifest" | "backend.put_file.after_rename" => "error-unpublished",
        // the create failed before the link; the local filesystem has settled: aborted
        "backend.create_if_absent.before_sync" | "backend.create_if_absent.before_link" => {
            "aborted"
        }
        // published; reconciliation proves it and re-establishes durability: committed
        "backend.create_if_absent.after_link" | "store.commit.after_manifest" => "committed",
        _ => unreachable!(),
    }
}

#[test]
fn local_commit_outcomes_are_classified_and_match_durable_state() {
    for point in POINTS {
        for action in [Action::Eio, Action::NoSpace] {
            let d = tempfile::tempdir().unwrap();
            let s = fresh(d.path());
            let mut t = s.begin().unwrap();
            t.put_bytes("ns", "k", b"ambiguous write", vec![]).unwrap();
            let res = fault::scoped(
                vec![Rule {
                    point: point.into(),
                    nth: 1,
                    action,
                }],
                || t.commit(),
            );
            let ctx = format!("{point} {action:?}: {res:?}");
            let on_disk = durable(d.path(), "k");
            match expected(point) {
                "committed" => {
                    assert!(res.is_ok(), "{ctx}");
                    assert_eq!(on_disk.as_deref(), Some(&b"ambiguous write"[..]), "{ctx}");
                    assert_eq!(s.reconcile_stats().committed, 1, "{ctx}");
                }
                "aborted" => {
                    assert!(matches!(res, Err(Error::Aborted(_))), "{ctx}");
                    assert_eq!(on_disk, None, "{ctx}");
                }
                _ => {
                    assert!(matches!(res, Err(Error::Io(_))), "{ctx}");
                    assert_eq!(on_disk, None, "{ctx}");
                }
            }
            assert_eq!(s.reconcile_stats().pending_seq, None, "{ctx}");
            // no temporary leaked by the failed create
            let tmp: Vec<_> = std::fs::read_dir(d.path().join("tmp"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            assert!(
                tmp.iter().all(|n| !n.to_string_lossy().starts_with("cia-")),
                "{ctx}: leaked {tmp:?}"
            );
        }
    }
}

#[test]
fn failed_directory_fsync_after_publication_is_indeterminate_never_success() {
    let d = tempfile::tempdir().unwrap();
    let s = fresh(d.path());
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k", b"unproven", vec![]).unwrap();
    let res = fault::scoped(
        vec![Rule {
            point: "backend.create_if_absent.sync_dir".into(),
            nth: 1,
            action: Action::Eio,
        }],
        || t.commit(),
    );
    assert!(matches!(res, Err(Error::Indeterminate(_))), "{res:?}");
    assert_eq!(s.reconcile_stats().unproven, 1);
    // Not pending: the store adopted the published state and keeps working.
    assert_eq!(s.reconcile_stats().pending_seq, None);
    assert_eq!(
        s.get_bytes("ns", "k", Selector::Latest).unwrap(),
        b"unproven"
    );
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k2", b"next", vec![]).unwrap();
    let ci = t.commit().unwrap();
    assert_eq!(Store::open_local(d.path()).unwrap().seq(), ci.seq);
}

/// An object-store-like backend over the local filesystem: creates do not settle on return,
/// and the next create can be made to fail in one of several ways.
struct Remote {
    inner: LocalBackend,
    mode: AtomicU8,
    /// A create that "timed out" but lands at the next read of its key, after that read has
    /// returned its (negative) answer: an in-flight request.
    in_flight: Mutex<Option<(String, Vec<u8>)>>,
    unreachable: std::sync::atomic::AtomicBool,
    creates: AtomicUsize,
}
const OK: u8 = 0;
const LAND_THEN_FAIL: u8 = 1; // applied, response lost
const FAIL_NO_LAND: u8 = 2; // never applied
const LAND_LATER: u8 = 3; // applied after the writer's negative read
const COMPETITOR: u8 = 4; // another writer takes the key, our request fails
const UNREACHABLE: u8 = 5; // request fails and the backend stays unreachable

impl Remote {
    fn arm(&self, m: u8) {
        self.mode.store(m, Ordering::SeqCst);
    }
    fn down(&self) -> nmm_core::Result<()> {
        if self.unreachable.load(Ordering::SeqCst) {
            return Err(Error::Io(std::io::Error::other("connection refused")));
        }
        Ok(())
    }
}

impl Backend for Remote {
    fn describe(&self) -> String {
        "remote-sim".into()
    }
    fn put_file(&self, key: &str, staged: &Path) -> nmm_core::Result<()> {
        self.down()?;
        self.inner.put_file(key, staged)
    }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> nmm_core::Result<bool> {
        self.down()?;
        self.creates.fetch_add(1, Ordering::SeqCst);
        let timeout = || {
            Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "request timed out",
            )))
        };
        if !key.starts_with("manifest/") {
            return self.inner.create_if_absent(key, data);
        }
        match self.mode.swap(OK, Ordering::SeqCst) {
            LAND_THEN_FAIL => {
                self.inner.create_if_absent(key, data)?;
                timeout()
            }
            FAIL_NO_LAND => timeout(),
            LAND_LATER => {
                *self.in_flight.lock().unwrap() = Some((key.to_string(), data.to_vec()));
                timeout()
            }
            COMPETITOR => {
                let mut m = nmm_core::manifest::decode(data).unwrap();
                m.op = "someone-else".into();
                self.inner
                    .create_if_absent(key, &nmm_core::manifest::encode(&m))?;
                timeout()
            }
            UNREACHABLE => {
                self.unreachable.store(true, Ordering::SeqCst);
                timeout()
            }
            _ => self.inner.create_if_absent(key, data),
        }
    }
    fn get(&self, key: &str) -> nmm_core::Result<Vec<u8>> {
        self.down()?;
        let r = self.inner.get(key);
        let landing = {
            let mut f = self.in_flight.lock().unwrap();
            if f.as_ref().is_some_and(|(k, _)| k == key) {
                f.take()
            } else {
                None
            }
        };
        if let Some((k, d)) = landing {
            self.inner.create_if_absent(&k, &d).unwrap();
        }
        r
    }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> nmm_core::Result<()> {
        self.down()?;
        self.inner.read_at(key, off, buf)
    }
    fn size(&self, key: &str) -> nmm_core::Result<u64> {
        self.down()?;
        self.inner.size(key)
    }
    fn list(&self, prefix: &str) -> nmm_core::Result<Vec<String>> {
        self.down()?;
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> nmm_core::Result<()> {
        self.down()?;
        self.inner.delete(key)
    }
    fn staging_dir(&self) -> std::path::PathBuf {
        self.inner.staging_dir()
    }
    fn io_stats(&self) -> IoStats {
        self.inner.io_stats()
    }
    // `create_settles_on_return` keeps the conservative default: false.
}

fn remote(dir: &Path) -> (Arc<Remote>, Store) {
    let b = Arc::new(Remote {
        inner: LocalBackend::open(dir).unwrap(),
        mode: AtomicU8::new(OK),
        in_flight: Mutex::new(None),
        unreachable: Default::default(),
        creates: AtomicUsize::new(0),
    });
    let s = Store::init(b.clone(), StoreConfig::default()).unwrap();
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "base", b"base v1", vec![]).unwrap();
    t.commit().unwrap();
    (b, s)
}

fn put(s: &Store, k: &str, v: &[u8]) -> nmm_core::Result<u64> {
    let mut t = s.begin()?;
    t.put_bytes("ns", k, v, vec![])?;
    t.commit().map(|c| c.seq)
}

#[test]
fn remote_lost_response_is_committed_by_reading_back_our_operation_id() {
    let d = tempfile::tempdir().unwrap();
    let (b, s) = remote(d.path());
    b.arm(LAND_THEN_FAIL);
    put(&s, "k", b"v").expect("the create landed; reconciliation must find our op id");
    assert_eq!(s.reconcile_stats().committed, 1);
    assert_eq!(s.reconcile_stats().redrives, 0);
    put(&s, "k2", b"w").unwrap();
    assert_eq!(durable(d.path(), "k").as_deref(), Some(&b"v"[..]));
}

#[test]
fn remote_negative_read_is_not_final_the_identical_create_is_redriven() {
    let d = tempfile::tempdir().unwrap();
    // never landed: the re-drive publishes it
    let (b, s) = remote(d.path());
    b.arm(FAIL_NO_LAND);
    put(&s, "k", b"v").unwrap();
    assert_eq!(s.reconcile_stats().redrives, 1);
    assert_eq!(durable(d.path(), "k").as_deref(), Some(&b"v"[..]));
    // landed after our negative read: the re-drive finds it exists, and the read finds our id
    let d2 = tempfile::tempdir().unwrap();
    let (b, s) = remote(d2.path());
    b.arm(LAND_LATER);
    put(&s, "k", b"late").unwrap();
    assert_eq!(s.reconcile_stats().redrives, 1);
    assert_eq!(durable(d2.path(), "k").as_deref(), Some(&b"late"[..]));
    put(&s, "k2", b"w").unwrap();
}

#[test]
fn remote_competing_writer_means_aborted_and_the_store_adopts_its_state() {
    let d = tempfile::tempdir().unwrap();
    let (b, s) = remote(d.path());
    b.arm(COMPETITOR);
    let r = put(&s, "k", b"v");
    assert!(matches!(r, Err(Error::Aborted(_))), "{r:?}");
    // The competitor's manifest is a copy of ours with another op id; the store follows it.
    assert_eq!(s.seq(), Store::open_local(d.path()).unwrap().seq());
    put(&s, "k2", b"w").expect("next commit after an abort");
}

#[test]
fn remote_unknown_outcome_blocks_commits_until_reconciled_then_recovers_in_place() {
    let d = tempfile::tempdir().unwrap();
    let (b, s) = remote(d.path());
    b.arm(UNREACHABLE);
    let r = put(&s, "k", b"v");
    assert!(matches!(r, Err(Error::Indeterminate(_))), "{r:?}");
    let pending = s.reconcile_stats().pending_seq.expect("pending");
    // While unknown, no new transaction may start: versions would be assigned from stale state.
    assert!(matches!(s.begin(), Err(Error::Indeterminate(_))));
    assert!(matches!(s.reconcile(), Err(Error::Indeterminate(_))));
    // The backend comes back; the next begin reconciles: never landed + within lease => re-drive.
    b.unreachable.store(false, Ordering::SeqCst);
    put(&s, "k2", b"w").expect("recovered without reopening");
    assert_eq!(s.reconcile_stats().pending_seq, None);
    // The pending op was re-driven and committed at `pending`; k2 followed it.
    let r = Store::open_local(d.path()).unwrap();
    assert_eq!(r.get_bytes("ns", "k", Selector::Latest).unwrap(), b"v");
    assert_eq!(r.seq(), pending + 1);
}
