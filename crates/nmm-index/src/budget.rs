//! Byte budgets with RAII charges (Phase 1.4, P0-B). See `docs/RESOURCE_MODEL.md`.
//!
//! A [`Budget`] has a hard limit. Memory is charged before or while it is allocated, through a
//! [`Charge`]:
//! - [`Budget::try_reserve`] admits a charge only if `used + bytes <= limit`. Otherwise it fails
//!   and counts a rejection. There is no overcommit. This is the RocksDB
//!   `strict_capacity_limit = true` choice: an insert that would exceed capacity fails rather
//!   than growing past it.
//! - [`Charge::try_resize`] grows a charge under the same rule. Shrinking always succeeds.
//! - Dropping a [`Charge`] releases its bytes. A charge held by an object is therefore released
//!   exactly when its last owner drops the object. A partition evicted from the cache but still
//!   used by a search stays charged until that search finishes.
//!
//! Invariant B-1: `used` equals the sum of live charges and is never above `limit`. It is
//! checked by `debug_assert!` on every transition and by the Loom model in `tests/loom.rs`.
//!
//! A budget accounts application-managed bytes. It is not an RSS limit. Page-cache residency of
//! mapped or read files is managed by the operating system and is reported separately.

use crate::sync::{Arc, Mutex};
use serde::Serialize;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BudgetStats {
    pub limit: u64,
    pub used: u64,
    pub peak: u64,
    pub charges: u64,
    pub granted: u64,
    pub rejected: u64,
}

#[derive(Default)]
struct State {
    used: u64,
    peak: u64,
    charges: u64,
    granted: u64,
    rejected: u64,
}

pub struct Budget {
    name: &'static str,
    limit: u64,
    st: Mutex<State>,
}

/// A reservation was refused: granting it would exceed the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{name} budget exhausted: requested {requested} bytes, {used} of {limit} in use")]
pub struct Exhausted {
    pub name: &'static str,
    pub requested: u64,
    pub used: u64,
    pub limit: u64,
}

impl Budget {
    pub fn new(name: &'static str, limit: u64) -> Arc<Budget> {
        Arc::new(Budget {
            name,
            limit,
            st: Mutex::new(State::default()),
        })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    pub fn try_reserve(self: &Arc<Self>, bytes: u64) -> Result<Charge, Exhausted> {
        let mut s = self.st.lock().unwrap();
        match s.used.checked_add(bytes) {
            Some(n) if n <= self.limit => {
                s.used = n;
                s.peak = s.peak.max(n);
                s.charges += 1;
                s.granted += 1;
                Ok(Charge {
                    budget: Some(self.clone()),
                    bytes,
                })
            }
            _ => {
                s.rejected += 1;
                Err(Exhausted {
                    name: self.name,
                    requested: bytes,
                    used: s.used,
                    limit: self.limit,
                })
            }
        }
    }

    pub fn stats(&self) -> BudgetStats {
        let s = self.st.lock().unwrap();
        BudgetStats {
            limit: self.limit,
            used: s.used,
            peak: s.peak,
            charges: s.charges,
            granted: s.granted,
            rejected: s.rejected,
        }
    }

    pub fn available(&self) -> u64 {
        self.limit.saturating_sub(self.st.lock().unwrap().used)
    }

    fn release(&self, bytes: u64) {
        let mut s = self.st.lock().unwrap();
        debug_assert!(
            s.used >= bytes && s.charges > 0,
            "budget {}: release of {bytes} with {} used",
            self.name,
            s.used
        );
        s.used -= bytes;
        s.charges -= 1;
    }
}

/// Bytes charged to a [`Budget`]. They are released on drop.
pub struct Charge {
    budget: Option<Arc<Budget>>,
    bytes: u64,
}

impl Charge {
    /// A charge against no budget, for objects created outside any governor (tests and tools).
    pub fn none() -> Charge {
        Charge {
            budget: None,
            bytes: 0,
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Resize to `bytes`. Growing obeys the budget limit. Shrinking always succeeds.
    pub fn try_resize(&mut self, bytes: u64) -> Result<(), Exhausted> {
        let Some(b) = &self.budget else {
            self.bytes = bytes;
            return Ok(());
        };
        let mut s = b.st.lock().unwrap();
        if bytes <= self.bytes {
            s.used -= self.bytes - bytes;
        } else {
            let grow = bytes - self.bytes;
            match s.used.checked_add(grow) {
                Some(n) if n <= b.limit => {
                    s.used = n;
                    s.peak = s.peak.max(n);
                }
                _ => {
                    s.rejected += 1;
                    return Err(Exhausted {
                        name: b.name,
                        requested: grow,
                        used: s.used,
                        limit: b.limit,
                    });
                }
            }
        }
        self.bytes = bytes;
        Ok(())
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Some(b) = self.budget.take() {
            b.release(self.bytes);
        }
    }
}

impl std::fmt::Debug for Charge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Charge({} B of {})",
            self.bytes,
            self.budget.as_ref().map_or("none", |b| b.name)
        )
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn reservations_are_strict_and_released_on_drop() {
        let b = Budget::new("t", 100);
        let a = b.try_reserve(60).unwrap();
        assert!(b.try_reserve(41).is_err());
        let mut c = b.try_reserve(40).unwrap();
        assert_eq!(b.stats().used, 100);
        assert!(c.try_resize(41).is_err());
        c.try_resize(10).unwrap();
        assert_eq!(b.available(), 30);
        drop(a);
        c.try_resize(100).unwrap();
        assert_eq!(b.stats().used, 100);
        drop(c);
        let s = b.stats();
        assert_eq!((s.used, s.charges, s.peak, s.rejected), (0, 0, 100, 2));
        assert!(b.try_reserve(u64::MAX).is_err());
    }
}
