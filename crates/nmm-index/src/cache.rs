//! Partition cache lifecycle (Phase 1.4, P1-A extraction of the Phase 1.2/1.3 logic in
//! `lib.rs`, plus P0-B byte admission). The module is generic over the cached value so that
//! the Loom models in `tests/loom.rs` run exactly this code. See `docs/CONCURRENCY.md` §3.
//!
//! The cache provides these guarantees:
//! - **C-1, one live instance per key.** Opens of a key are serialized by that key's
//!   single-flight gate. Under the gate, a live instance (cached, or evicted but still held
//!   somewhere) is always reused before `open` runs.
//! - **C-2, bounded count.** At most `max_open` entries are cached. Victims are returned to the
//!   caller and dropped outside the cache lock.
//! - **C-3, byte admission.** An open first reserves its estimated cost from the [`Budget`]. If
//!   the reservation fails, the cache evicts unpinned least-recently-used entries one at a time,
//!   and only entries whose sole owner is the cache, because evicting a pinned one frees
//!   nothing. If nothing can be evicted, the open is rejected with [`OpenError::Exhausted`]
//!   rather than exceeding the budget.
//! - **C-4, lock order.** The order is gate, then cache lock, then budget lock. The cache lock
//!   is never held while `open` runs or while a victim is dropped. Victim drops can unmap
//!   files and free memory, which may be slow.

use crate::budget::{Budget, Charge, Exhausted};
use crate::sync::{Arc, Mutex, MutexGuard, Weak};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub opens: u64,
    pub rejected_opens: u64,
    pub revived: u64,
}

struct Inner<V> {
    max_open: usize,
    tick: u64,
    entries: HashMap<String, (u64, Arc<V>)>,
    live: HashMap<String, Weak<V>>,
    opening: HashMap<String, Arc<Mutex<()>>>,
    c: Counters,
}

pub(crate) struct PartCache<V> {
    inner: Mutex<Inner<V>>,
    budget: Arc<Budget>,
}

#[derive(Debug)]
pub(crate) enum OpenError<E> {
    /// The budget could not admit the open, even after every unpinned entry was evicted.
    Exhausted(Exhausted),
    Open(E),
}

impl<V> Inner<V> {
    fn insert(&mut self, k: String, v: Arc<V>) -> Vec<Arc<V>> {
        self.live.insert(k.clone(), Arc::downgrade(&v));
        if self.live.len() > 2 * self.max_open + 16 {
            self.live.retain(|_, w| w.strong_count() > 0);
        }
        self.tick += 1;
        self.entries.insert(k, (self.tick, v));
        self.evict_to_capacity()
    }
    fn evict_to_capacity(&mut self) -> Vec<Arc<V>> {
        let mut out = Vec::new();
        while self.entries.len() > self.max_open {
            let Some(victim) = self.entries.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else { break };
            if let Some((_, p)) = self.entries.remove(&victim) {
                out.push(p);
            }
            self.c.evictions += 1;
        }
        out
    }
    /// Remove the least recently used entry that only the cache owns, if there is one.
    fn evict_one_unpinned(&mut self) -> Option<Arc<V>> {
        let k = self.entries.iter().filter(|(_, (_, v))| Arc::strong_count(v) == 1).min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone())?;
        self.c.evictions += 1;
        self.entries.remove(&k).map(|e| e.1)
    }
    /// Retire `k`'s gate if no other thread is waiting on it. The map and the caller hold the
    /// only two references.
    fn release_gate(&mut self, k: &str, gate: &Arc<Mutex<()>>) {
        if self.opening.get(k).is_some_and(|g| Arc::ptr_eq(g, gate) && Arc::strong_count(g) == 2) {
            self.opening.remove(k);
        }
    }
}

impl<V> PartCache<V> {
    pub fn new(max_open: usize, budget: Arc<Budget>) -> Self {
        PartCache {
            inner: Mutex::new(Inner { max_open: max_open.max(1), tick: 0, entries: HashMap::new(), live: HashMap::new(), opening: HashMap::new(), c: Counters::default() }),
            budget,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<V>> {
        self.inner.lock().unwrap()
    }

    pub fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }

    pub fn counters(&self) -> (Counters, usize, usize) {
        let g = self.lock();
        (g.c, g.entries.len(), g.max_open)
    }

    pub fn cached(&self) -> Vec<Arc<V>> {
        self.lock().entries.values().map(|e| e.1.clone()).collect()
    }

    pub fn set_max_open(&self, n: usize) {
        let victims = {
            let mut g = self.lock();
            g.max_open = n.max(1);
            g.evict_to_capacity()
        };
        drop(victims);
    }

    /// Evict unpinned entries, least recently used first, until `bytes` are available in the
    /// budget or nothing more can be evicted. It returns whether `bytes` are available.
    pub fn make_room(&self, bytes: u64) -> bool {
        loop {
            if self.budget.available() >= bytes {
                return true;
            }
            let victim = self.lock().evict_one_unpinned();
            match victim {
                Some(v) => drop(v), // outside the cache lock: releases its charge
                None => return self.budget.available() >= bytes,
            }
        }
    }

    /// Reserve `bytes`, evicting unpinned entries as needed (C-3).
    pub fn reserve(&self, bytes: u64) -> Result<Charge, Exhausted> {
        loop {
            match self.budget.try_reserve(bytes) {
                Ok(c) => return Ok(c),
                Err(e) => {
                    let victim = self.lock().evict_one_unpinned();
                    match victim {
                        Some(v) => drop(v),
                        None => return Err(e),
                    }
                }
            }
        }
    }

    /// The cached instance for `k`, or one opened by `open`. `open` receives a charge of
    /// `estimate` bytes. It must keep that charge inside the value it returns, resized to the
    /// value's measured cost, so the bytes stay charged until the value's last owner drops it.
    /// If `open` returns `Ok(None)`, nothing exists to open.
    pub fn get_or_open<E>(&self, k: &str, estimate: impl FnOnce() -> u64, open: impl FnOnce(Charge) -> Result<Option<V>, E>) -> Result<Option<Arc<V>>, OpenError<E>> {
        let gate = {
            let mut g = self.lock();
            if let Some((t, p)) = g.entries.get(k).map(|e| (e.0, e.1.clone())) {
                let _ = t;
                g.tick += 1;
                let tick = g.tick;
                g.entries.get_mut(k).unwrap().0 = tick;
                g.c.hits += 1;
                return Ok(Some(p));
            }
            g.c.misses += 1;
            g.opening.entry(k.to_string()).or_default().clone()
        };
        let _flight = gate.lock().unwrap();
        {
            let mut g = self.lock();
            let found = g.entries.get(k).map(|e| e.1.clone()).or_else(|| g.live.get(k).and_then(|w| w.upgrade()));
            if let Some(p) = found {
                // opened by another thread while we waited, or evicted but still held: reuse it
                if !g.entries.contains_key(k) {
                    g.c.revived += 1;
                }
                let victims = g.insert(k.to_string(), p.clone());
                g.release_gate(k, &gate);
                drop(g);
                drop(victims);
                return Ok(Some(p));
            }
        }
        let charge = match self.reserve(estimate()) {
            Ok(c) => c,
            Err(e) => {
                let mut g = self.lock();
                g.c.rejected_opens += 1;
                g.release_gate(k, &gate);
                return Err(OpenError::Exhausted(e));
            }
        };
        let opened = open(charge);
        let mut g = self.lock();
        let v = match opened {
            Ok(Some(v)) => Arc::new(v),
            Ok(None) => {
                g.release_gate(k, &gate);
                return Ok(None);
            }
            Err(e) => {
                g.release_gate(k, &gate);
                return Err(OpenError::Open(e));
            }
        };
        g.c.opens += 1;
        let victims = g.insert(k.to_string(), v.clone());
        g.release_gate(k, &gate);
        drop(g);
        drop(victims);
        Ok(Some(v))
    }

    /// Forget `v` as the instance for `k`, in both the cache and the live set, so that the next
    /// use opens afresh. Holders keep their reference. This is used after a failed update
    /// (I-L2).
    pub fn discard(&self, k: &str, v: &Arc<V>) {
        let victim = {
            let mut g = self.lock();
            if g.live.get(k).and_then(|w| w.upgrade()).is_some_and(|p| Arc::ptr_eq(&p, v)) {
                g.live.remove(k);
            }
            match g.entries.get(k) {
                Some(e) if Arc::ptr_eq(&e.1, v) => g.entries.remove(k),
                _ => None,
            }
        };
        drop(victim);
    }

    /// The live instance for `k`, if any, without opening it or touching the LRU order.
    #[cfg(any(test, loom))]
    pub fn live(&self, k: &str) -> Option<Arc<V>> {
        let g = self.lock();
        g.entries.get(k).map(|e| e.1.clone()).or_else(|| g.live.get(k).and_then(|w| w.upgrade()))
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    struct Part {
        _c: Charge,
    }

    #[test]
    fn byte_admission_evicts_unpinned_and_rejects_when_only_pinned_remain() {
        let b = Budget::new("cache", 100);
        let c: PartCache<Part> = PartCache::new(64, b.clone());
        let open = |ch: Charge| Ok::<_, ()>(Some(Part { _c: ch }));
        let a = c.get_or_open("a", || 60, open).unwrap().unwrap();
        // "a" is pinned (we hold it): opening "b" (60) cannot fit and nothing is evictable
        assert!(matches!(c.get_or_open("b", || 60, open), Err(OpenError::Exhausted(_))));
        assert_eq!(b.stats().used, 60);
        drop(a);
        // now "a" is held only by the cache: it is evicted to admit "b"
        let bb = c.get_or_open("b", || 60, open).unwrap().unwrap();
        assert_eq!(b.stats().used, 60);
        assert!(c.live("a").is_none());
        // an evicted-but-held instance stays charged and is revived, not reopened
        c.set_max_open(1);
        let small = c.get_or_open("s", || 10, open).unwrap().unwrap(); // evicts "b" by count; we hold it
        assert_eq!(b.stats().used, 70);
        let again = c.get_or_open("b", || 60, open).unwrap().unwrap();
        assert!(Arc::ptr_eq(&bb, &again));
        assert_eq!(c.counters().0.revived, 1);
        drop((bb, again, small));
        c.set_max_open(64);
        let (cnt, n, _) = c.counters();
        assert!(cnt.rejected_opens == 1 && n >= 1);
        // a value larger than the whole budget is rejected, never admitted
        assert!(matches!(c.get_or_open("huge", || 101, open), Err(OpenError::Exhausted(_))));
        assert!(b.stats().used <= 100);
    }
}
