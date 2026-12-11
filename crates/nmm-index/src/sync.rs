//! Synchronization primitives used by [`crate::cache`] and [`crate::budget`].
//!
//! When built with `--cfg loom`, these are Loom's model-checked types, so the Loom tests in
//! `tests/loom.rs` run the production cache and budget code under every interleaving that Loom
//! explores. In normal builds they are the `std` types. `Arc` and `Weak` stay `std` in both
//! builds, because Loom has no `Weak`. The reference counts are read only under the cache mutex,
//! which Loom does model (docs/CONCURRENCY.md §3).

#[cfg(loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard};
#[cfg(not(loom))]
pub(crate) use std::sync::{Mutex, MutexGuard};

pub(crate) use std::sync::{Arc, Weak};
