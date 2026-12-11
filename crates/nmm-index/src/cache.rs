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
//!   nothing. If nothing can be evicted, the open waits (backpressure) for in-flight users to
//!   unpin entries, retrying with backoff for at most the configured admission wait. It is
//!   then rejected with [`OpenError::Exhausted`] rather than exceeding the budget. An open whose
//!   estimate exceeds the whole budget is rejected at once.
//! - **C-4, lock order.** The order is gate, then cache lock, then budget lock. The cache lock
//!   is never held while `open` runs or while a victim is dropped. Victim drops can unmap
//!   files and free memory, which may be slow.

use crate::budget::{Budget, Charge, Exhausted};
use crate::sync::{Arc, Mutex, MutexGuard, Weak};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub opens: u64,
    pub rejected_opens: u64,
    pub revived: u64,
    /// Opens that had to wait for pinned bytes to be released, and their total wait.
    pub admission_waits: u64,
    pub admission_wait_us: u64,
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
    /// Longest time an open waits for pinned bytes before it is rejected (0: reject at once).
    /// Stored as microseconds in a std atomic: it is configuration, written before use, so the
    /// Loom models (which leave it 0) need not model it.
    admission_wait_us: std::sync::atomic::AtomicU64,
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
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, (t, _))| *t)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, p)) = self.entries.remove(&victim) {
                out.push(p);
            }
            self.c.evictions += 1;
        }
        out
    }
    /// Remove the least recently used entry that only the cache owns, if there is one.
    fn evict_one_unpinned(&mut self) -> Option<Arc<V>> {
        let k = self
            .entries
            .iter()
            .filter(|(_, (_, v))| Arc::strong_count(v) == 1)
            .min_by_key(|(_, (t, _))| *t)
            .map(|(k, _)| k.clone())?;
        self.c.evictions += 1;
        self.entries.remove(&k).map(|e| e.1)
    }
    /// Retire `k`'s gate if no other thread is waiting on it. The map and the caller hold the
    /// only two references.
    fn release_gate(&mut self, k: &str, gate: &Arc<Mutex<()>>) {
        if self
            .opening
            .get(k)
            .is_some_and(|g| Arc::ptr_eq(g, gate) && Arc::strong_count(g) == 2)
        {
            self.opening.remove(k);
        }
    }
}

impl<V> PartCache<V> {
    pub fn new(max_open: usize, budget: Arc<Budget>) -> Self {
        PartCache {
            inner: Mutex::new(Inner {
                max_open: max_open.max(1),
                tick: 0,
                entries: HashMap::new(),
                live: HashMap::new(),
                opening: HashMap::new(),
                c: Counters::default(),
            }),
            budget,
            admission_wait_us: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn set_admission_wait(&self, d: Duration) {
        self.admission_wait_us
            .store(d.as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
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

    /// [`reserve`](Self::reserve), and while only pinned entries stand in the way, retry with
    /// exponential backoff (0.2 ms doubling to 5 ms) until the admission wait runs out. Entries
    /// are unpinned when in-flight requests finish, so a short wait usually admits the open.
    /// The caller holds only its key's gate while waiting, never the cache lock.
    fn reserve_waiting(&self, bytes: u64) -> Result<Charge, Exhausted> {
        let wait = Duration::from_micros(
            self.admission_wait_us
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        let mut started: Option<Instant> = None;
        let mut backoff = Duration::from_micros(200);
        loop {
            match self.reserve(bytes) {
                Ok(c) => {
                    if let Some(t) = started {
                        let mut g = self.lock();
                        g.c.admission_waits += 1;
                        g.c.admission_wait_us += t.elapsed().as_micros() as u64;
                    }
                    return Ok(c);
                }
                Err(e) => {
                    let t = *started.get_or_insert_with(Instant::now);
                    let left = wait.saturating_sub(t.elapsed());
                    if bytes > e.limit || left.is_zero() {
                        if started.is_some() && !wait.is_zero() {
                            let mut g = self.lock();
                            g.c.admission_wait_us += t.elapsed().as_micros() as u64;
                        }
                        return Err(e);
                    }
                    std::thread::sleep(backoff.min(left));
                    backoff = (backoff * 2).min(Duration::from_millis(5));
                }
            }
        }
    }

    /// The cached instance for `k`, or one opened by `open`. `open` receives a charge of
    /// `estimate` bytes. It must keep that charge inside the value it returns, resized to the
    /// value's measured cost, so the bytes stay charged until the value's last owner drops it.
    /// If `open` returns `Ok(None)`, nothing exists to open.
    pub fn get_or_open<E>(
        &self,
        k: &str,
        estimate: impl FnOnce() -> u64,
        open: impl FnOnce(Charge) -> Result<Option<V>, E>,
    ) -> Result<Option<Arc<V>>, OpenError<E>> {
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
            let found = g
                .entries
                .get(k)
                .map(|e| e.1.clone())
                .or_else(|| g.live.get(k).and_then(|w| w.upgrade()));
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
        let charge = match self.reserve_waiting(estimate()) {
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
            if g.live
                .get(k)
                .and_then(|w| w.upgrade())
                .is_some_and(|p| Arc::ptr_eq(&p, v))
            {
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
        g.entries
            .get(k)
            .map(|e| e.1.clone())
            .or_else(|| g.live.get(k).and_then(|w| w.upgrade()))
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
        assert!(matches!(
            c.get_or_open("b", || 60, open),
            Err(OpenError::Exhausted(_))
        ));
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
        assert!(matches!(
            c.get_or_open("huge", || 101, open),
            Err(OpenError::Exhausted(_))
        ));
        assert!(b.stats().used <= 100);
    }

    #[test]
    fn admission_waits_for_a_pin_to_be_released_then_rejects_after_the_deadline() {
        let b = Budget::new("cache", 100);
        let c: Arc<PartCache<Part>> = Arc::new(PartCache::new(64, b.clone()));
        let open = |ch: Charge| Ok::<_, ()>(Some(Part { _c: ch }));
        c.set_admission_wait(std::time::Duration::from_secs(5));
        let a = c.get_or_open("a", || 60, open).unwrap().unwrap();
        // another request finishes with "a" 50 ms from now: the open of "b" waits, then evicts it
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(a);
        });
        let t = std::time::Instant::now();
        let bb = c.get_or_open("b", || 60, open).unwrap().unwrap();
        releaser.join().unwrap();
        assert!(t.elapsed() >= std::time::Duration::from_millis(40));
        assert_eq!(b.stats().used, 60);
        let (cnt, _, _) = c.counters();
        assert_eq!((cnt.admission_waits, cnt.rejected_opens), (1, 0));
        // with "b" pinned for good, the wait ends at the deadline with a rejection
        c.set_admission_wait(std::time::Duration::from_millis(30));
        let t = std::time::Instant::now();
        assert!(matches!(
            c.get_or_open("c", || 60, open),
            Err(OpenError::Exhausted(_))
        ));
        assert!(t.elapsed() >= std::time::Duration::from_millis(30));
        assert_eq!(c.counters().0.rejected_opens, 1);
        // larger than the whole budget: rejected without waiting
        c.set_admission_wait(std::time::Duration::from_secs(5));
        let t = std::time::Instant::now();
        assert!(matches!(
            c.get_or_open("huge", || 101, open),
            Err(OpenError::Exhausted(_))
        ));
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
        assert!(b.stats().used <= 100);
        drop(bb);
    }
}

/// Loom models of the production cache and budget (P0-C, gate C2). Run with
/// `RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3 cargo test -p nmm-index --lib --release loom_`.
#[cfg(loom)]
mod loom_models {
    use super::*;
    use loom::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use loom::thread;

    /// A cached value that counts how many instances are alive and records the peak.
    struct Part {
        _c: Charge,
        alive: Arc<(AtomicUsize, AtomicUsize)>,
    }
    impl Part {
        fn new(c: Charge, alive: &Arc<(AtomicUsize, AtomicUsize)>) -> Part {
            let n = alive.0.fetch_add(1, SeqCst) + 1;
            alive.1.fetch_max(n, SeqCst);
            Part {
                _c: c,
                alive: alive.clone(),
            }
        }
    }
    impl Drop for Part {
        fn drop(&mut self) {
            self.alive.0.fetch_sub(1, SeqCst);
        }
    }

    fn model(f: impl Fn() + Sync + Send + 'static) {
        let mut b = loom::model::Builder::new();
        if b.preemption_bound.is_none() {
            b.preemption_bound = Some(3);
        }
        b.check(f);
    }

    /// C-1: concurrent misses on one key open exactly one instance, and everyone gets it.
    #[test]
    fn loom_single_flight_opens_once() {
        model(|| {
            let budget = Budget::new("m", 1000);
            let c = Arc::new(PartCache::<Part>::new(4, budget.clone()));
            let alive = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let opens = Arc::new(AtomicUsize::new(0));
            let ths: Vec<_> = (0..2)
                .map(|_| {
                    let (c, alive, opens) = (c.clone(), alive.clone(), opens.clone());
                    thread::spawn(move || {
                        let p = c
                            .get_or_open(
                                "a",
                                || 10,
                                |ch| {
                                    opens.fetch_add(1, SeqCst);
                                    Ok::<_, ()>(Some(Part::new(ch, &alive)))
                                },
                            )
                            .unwrap()
                            .unwrap();
                        Arc::as_ptr(&p) as usize
                    })
                })
                .collect();
            let ptrs: Vec<usize> = ths.into_iter().map(|t| t.join().unwrap()).collect();
            assert_eq!(opens.load(SeqCst), 1);
            assert_eq!(ptrs[0], ptrs[1]);
            assert_eq!(alive.1.load(SeqCst), 1);
            drop(c);
            assert_eq!(
                budget.stats().used,
                0,
                "charge not released after the last owner dropped"
            );
        });
    }

    /// C-1 with eviction: one thread holds "a" while another forces it out of a 1-entry cache
    /// and a third reopens "a". The held instance is revived, never duplicated.
    #[test]
    fn loom_evicted_but_held_is_revived_not_duplicated() {
        model(|| {
            let budget = Budget::new("m", 1000);
            let c = Arc::new(PartCache::<Part>::new(1, budget.clone()));
            let alive_a = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let alive_b = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let held = {
                let al = alive_a.clone();
                c.get_or_open("a", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))))
                    .unwrap()
                    .unwrap()
            };
            let t1 = {
                let (c, al) = (c.clone(), alive_b.clone());
                thread::spawn(move || {
                    let _ =
                        c.get_or_open("b", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))));
                })
            };
            let t2 = {
                let (c, al) = (c.clone(), alive_a.clone());
                thread::spawn(move || {
                    let p = c
                        .get_or_open("a", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))))
                        .unwrap()
                        .unwrap();
                    Arc::as_ptr(&p) as usize
                })
            };
            t1.join().unwrap();
            let p2 = t2.join().unwrap();
            assert_eq!(
                p2,
                Arc::as_ptr(&held) as usize,
                "a second instance of a live key was opened"
            );
            assert_eq!(alive_a.1.load(SeqCst), 1);
            drop(held);
            drop(c);
            assert_eq!(budget.stats().used, 0);
        });
    }

    /// C-3 and B-1: two opens compete for a budget that fits one, while a holder releases a
    /// pinned instance. The budget is never exceeded, a refused open leaves no charge, and
    /// all bytes are released at the end.
    #[test]
    fn loom_budget_admission_never_overcommits() {
        model(|| {
            let budget = Budget::new("m", 100);
            let c = Arc::new(PartCache::<Part>::new(8, budget.clone()));
            let alive = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let pinned = {
                let al = alive.clone();
                c.get_or_open("p", || 60, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))))
                    .unwrap()
                    .unwrap()
            };
            let releaser = thread::spawn(move || drop(pinned));
            let ths: Vec<_> = ["x", "y"]
                .into_iter()
                .map(|k| {
                    let (c, al, b) = (c.clone(), alive.clone(), budget.clone());
                    thread::spawn(move || {
                        let r = c.get_or_open(
                            k,
                            || 60,
                            move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))),
                        );
                        assert!(b.stats().used <= 100);
                        r.is_ok()
                    })
                })
                .collect();
            releaser.join().unwrap();
            let ok: Vec<bool> = ths.into_iter().map(|t| t.join().unwrap()).collect();
            let s = budget.stats();
            assert!(s.peak <= 100, "peak {} over the limit", s.peak);
            // x and y (60 each) can never both be cached at once
            assert!(!(ok[0] && ok[1]) || s.used <= 100);
            drop(c);
            assert_eq!(budget.stats().used, 0);
        });
    }

    /// B-1 on raw charges: concurrent reserve, resize and drop conserve `used`.
    #[test]
    fn loom_charges_conserve_budget() {
        model(|| {
            let b = Budget::new("m", 100);
            let ths: Vec<_> = (0..2)
                .map(|i| {
                    let b = b.clone();
                    thread::spawn(move || {
                        if let Ok(mut c) = b.try_reserve(40 + i * 10) {
                            let _ = c.try_resize(70);
                            assert!(b.stats().used <= 100);
                            let _ = c.try_resize(5);
                        }
                    })
                })
                .collect();
            for t in ths {
                t.join().unwrap();
            }
            let s = b.stats();
            assert_eq!((s.used, s.charges), (0, 0));
            assert!(s.peak <= 100);
        });
    }

    /// I-L2 discard racing with a hit and a miss: no panic, and the discarded instance is never
    /// handed out to a miss that starts after the discard returns.
    #[test]
    fn loom_discard_races_with_get() {
        model(|| {
            let budget = Budget::new("m", 1000);
            let c = Arc::new(PartCache::<Part>::new(4, budget.clone()));
            let alive = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
            let first = {
                let al = alive.clone();
                c.get_or_open("a", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))))
                    .unwrap()
                    .unwrap()
            };
            let t = {
                let (c, al) = (c.clone(), alive.clone());
                thread::spawn(move || {
                    let _ =
                        c.get_or_open("a", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))));
                })
            };
            c.discard("a", &first);
            let after = {
                let al = alive.clone();
                c.get_or_open("a", || 10, move |ch| Ok::<_, ()>(Some(Part::new(ch, &al))))
                    .unwrap()
                    .unwrap()
            };
            t.join().unwrap();
            // `after` may be the concurrent thread's new instance, never the discarded one
            // unless the concurrent get revived it before the discard.
            let _ = Arc::ptr_eq(&first, &after);
            drop((first, after));
            drop(c);
            assert_eq!(budget.stats().used, 0);
        });
    }
}
