//! NMM core: content-addressed, compressed, versioned storage engine.
//!
//! Layering (bottom-up):
//! - [`hash`]: tenant-keyed BLAKE3 identifiers.
//! - [`chunker`]: bounded-memory FastCDC (v2020) over streaming input.
//! - [`codec`]: adaptive lossless compression of independent frames.
//! - [`enc`]: bounds-checked binary encoding used by all on-disk formats.
//! - [`segment`]: immutable segment files (frames + footer index + commit records).
//! - [`record`]: catalog records (object versions, tombstones).
//! - [`backend`]: durable blob storage (local filesystem; fault injection for tests).
//! - [`manifest`]: atomically published, checksummed manifest sequence.
//! - [`store`]: the engine (transactions, reads, verify, stats).
//! - [`fault`]: named fault points at commit boundaries (crash and error injection).
//! - [`outcome`]: the pure decision rules of commit reconciliation (Phase 1.5, R-5).

pub mod backend;
pub mod chunker;
pub mod codec;
pub mod enc;
pub mod error;
pub mod fault;
pub mod hash;
pub mod iostat;
pub mod keys;
pub mod maintenance;
pub mod manifest;
pub mod outcome;
pub mod record;
pub mod s3;
pub mod segment;
pub mod store;

pub use backend::PowerLossBackend;
pub use error::{Error, Result};
pub use hash::Hash32;
pub use maintenance::MergeOptions;
pub use store::{BatchItem, DanglingRef, GroupOk, GroupOp, GroupResult, ReferenceScan, CompactOptions, CompactReport, Footprint, GcOptions, GcReport, MergePlan, MergeReport, NsPolicy, ObjectInfo, PinInfo, PreparedMerge, ReconcileStats, Store, StoreConfig};
