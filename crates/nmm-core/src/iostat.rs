//! Write attribution and phase timers (Phase 1.6, Workstream A).
//!
//! Process-wide counters that say *where* the bytes an NMM process writes come from, and where
//! the writer thread's time goes. They are pure accounting: nothing here changes what is written,
//! when, or in which order, and recording costs a few relaxed atomic adds.
//!
//! Bytes are *logical*: the length handed to `write`/`put_file`/`create_if_absent`. The kernel
//! writes whole pages and journal blocks, so `/proc/<pid>/io` `write_bytes` (the gate statistic)
//! is larger; the difference is reported as the unattributed remainder.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Categories of bytes written. `name()` is the `/metrics` label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    /// Segment written by a commit (`Txn::seal`).
    SegCommit,
    /// Segment written by `merge_segments`.
    SegMerge,
    /// Segment written by `compact`.
    SegCompact,
    /// `manifest/<seq>` (every publication).
    Manifest,
    /// `ckpt/<seq>.nck` catalog checkpoint.
    CatalogCkpt,
    /// `pin/` and `gc/boundary-*`.
    PinBoundary,
    /// Index side log (`frags.log`) appends.
    IdxSideLog,
    /// Index side-table checkpoint generations.
    IdxSideCkpt,
    /// Index `meta.json`.
    IdxMeta,
    /// Tantivy files written outside merge threads (segment flushes at commit, `meta.json`).
    TantivyCommit,
    /// Tantivy files written by Tantivy's merge threads.
    TantivyMerge,
}

pub const CATS: [Cat; 11] = [
    Cat::SegCommit,
    Cat::SegMerge,
    Cat::SegCompact,
    Cat::Manifest,
    Cat::CatalogCkpt,
    Cat::PinBoundary,
    Cat::IdxSideLog,
    Cat::IdxSideCkpt,
    Cat::IdxMeta,
    Cat::TantivyCommit,
    Cat::TantivyMerge,
];

impl Cat {
    pub fn name(self) -> &'static str {
        match self {
            Cat::SegCommit => "seg_commit",
            Cat::SegMerge => "seg_merge",
            Cat::SegCompact => "seg_compact",
            Cat::Manifest => "manifest",
            Cat::CatalogCkpt => "catalog_ckpt",
            Cat::PinBoundary => "pin_boundary",
            Cat::IdxSideLog => "idx_side_log",
            Cat::IdxSideCkpt => "idx_side_ckpt",
            Cat::IdxMeta => "idx_meta",
            Cat::TantivyCommit => "tantivy_commit",
            Cat::TantivyMerge => "tantivy_merge",
        }
    }
}

const N: usize = CATS.len();
static BYTES: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FILES: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

/// Record one write of `bytes` to a new file (`new_file`) or an append.
pub fn wrote(c: Cat, bytes: u64, new_file: bool) {
    BYTES[c as usize].fetch_add(bytes, Relaxed);
    if new_file {
        FILES[c as usize].fetch_add(1, Relaxed);
    }
}

/// `(category, bytes, files)` for every category.
pub fn snapshot() -> Vec<(Cat, u64, u64)> {
    CATS.iter()
        .map(|&c| {
            (
                c,
                BYTES[c as usize].load(Relaxed),
                FILES[c as usize].load(Relaxed),
            )
        })
        .collect()
}

/// Timed phases. `name()` is the `/metrics` label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Planning a merge (pure, on the state's manifest).
    MergePlan,
    /// Reading merge inputs and writing the output to staging.
    MergePrepare,
    /// Making a merge output durable and visible (`put_file`).
    MergeUpload,
    /// Publishing the merged manifest (`Store::publish`).
    MergePublish,
    /// Bringing in-memory state to the merged manifest.
    MergeInstall,
    /// `refresh`: reading and decoding the newest manifest.
    RefreshManifest,
    /// `refresh`: loading a catalog checkpoint.
    RefreshCkpt,
    /// `refresh`: reading segment footers not covered by a checkpoint.
    RefreshFooters,
    /// `refresh`: rebuilding or extending the in-memory catalog.
    RefreshBuild,
    /// Publishing a commit's manifest (`Store::publish` from `Txn::commit`).
    CommitPublish,
    /// Writing a catalog checkpoint.
    CatalogCkpt,
}

pub const PHASES: [Phase; 11] = [
    Phase::MergePlan,
    Phase::MergePrepare,
    Phase::MergeUpload,
    Phase::MergePublish,
    Phase::MergeInstall,
    Phase::RefreshManifest,
    Phase::RefreshCkpt,
    Phase::RefreshFooters,
    Phase::RefreshBuild,
    Phase::CommitPublish,
    Phase::CatalogCkpt,
];

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::MergePlan => "merge_plan",
            Phase::MergePrepare => "merge_prepare",
            Phase::MergeUpload => "merge_upload",
            Phase::MergePublish => "merge_publish",
            Phase::MergeInstall => "merge_install",
            Phase::RefreshManifest => "refresh_manifest",
            Phase::RefreshCkpt => "refresh_ckpt",
            Phase::RefreshFooters => "refresh_footers",
            Phase::RefreshBuild => "refresh_build",
            Phase::CommitPublish => "commit_publish",
            Phase::CatalogCkpt => "catalog_ckpt",
        }
    }
}

const P: usize = PHASES.len();
static T_SUM: [AtomicU64; P] = [const { AtomicU64::new(0) }; P];
static T_N: [AtomicU64; P] = [const { AtomicU64::new(0) }; P];
static T_MAX: [AtomicU64; P] = [const { AtomicU64::new(0) }; P];

/// Record one occurrence of `p` that took `us` microseconds.
pub fn timed(p: Phase, us: u64) {
    T_SUM[p as usize].fetch_add(us, Relaxed);
    T_N[p as usize].fetch_add(1, Relaxed);
    T_MAX[p as usize].fetch_max(us, Relaxed);
}

/// Time `f` as phase `p`.
pub fn time<T>(p: Phase, f: impl FnOnce() -> T) -> T {
    let t = std::time::Instant::now();
    let r = f();
    timed(p, t.elapsed().as_micros() as u64);
    r
}

/// `(phase, total µs, count, max µs)` for every phase.
pub fn timers() -> Vec<(Phase, u64, u64, u64)> {
    PHASES
        .iter()
        .map(|&p| {
            (
                p,
                T_SUM[p as usize].load(Relaxed),
                T_N[p as usize].load(Relaxed),
                T_MAX[p as usize].load(Relaxed),
            )
        })
        .collect()
}
