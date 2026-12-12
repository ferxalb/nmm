//! Named fault points at commit and publication boundaries (Phase 1.4, P0-C).
//!
//! Production code calls [`hit`] at a named boundary, such as `"store.commit.before_manifest"`.
//! The call is one relaxed atomic load when no fault is configured, so the points stay in release
//! builds. That lets real-process crash tests use the shipped executable.
//!
//! Faults are configured in one of two ways:
//! - **Process-wide**, from the `NMM_FAULT` environment variable. It is read once, at the first
//!   [`hit`]. Syntax: `point@n=action[,point@n=action...]`, where the action fires on the `n`-th
//!   hit of `point`, counting from 1. Actions:
//!   - `kill`: SIGKILL this process (Unix). Elsewhere, abort.
//!   - `err`: return an I/O error with kind `StorageFull`, standing in for ENOSPC.
//!   - `eio`: return a generic I/O error, standing in for EIO from `fsync`.
//!   - `delay<ms>` (Phase 1 closure): sleep `ms` milliseconds, then continue normally. It stands
//!     in for a stalled device (a slow fsync), so that tests can hold a thread at a boundary.
//! - **Thread-scoped**, for in-process tests, with [`scoped`]. Rules apply only to hits on the
//!   calling thread, so tests running in parallel do not interfere.
//!
//! The list of points is in `docs/FAILURE_MODEL.md`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Kill,
    /// `ErrorKind::StorageFull` (ENOSPC).
    NoSpace,
    /// A generic I/O error, as from a failed `fsync`.
    Eio,
    /// Sleep this many milliseconds, then continue (a stalled device).
    Delay(u64),
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub point: String,
    /// Fire on the `nth` hit (1-based) and only then.
    pub nth: u64,
    pub action: Action,
}

static ANY: AtomicBool = AtomicBool::new(false);
static ENV_INIT: OnceLock<()> = OnceLock::new();
static GLOBAL: Mutex<Vec<(Rule, u64)>> = Mutex::new(Vec::new());
/// Total hits on any point since start (observability for tests).
static HITS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static LOCAL: RefCell<Vec<(Rule, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Parse `point@n=action,...`. Unknown actions are an error.
pub fn parse(spec: &str) -> Result<Vec<Rule>, String> {
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (lhs, act) = part.split_once('=').ok_or_else(|| format!("fault rule without '=': {part}"))?;
        let (point, nth) = match lhs.split_once('@') {
            Some((p, n)) => (p, n.parse::<u64>().map_err(|_| format!("bad hit count in {part}"))?),
            None => (lhs, 1),
        };
        let action = match act {
            "kill" => Action::Kill,
            "err" | "enospc" => Action::NoSpace,
            "eio" => Action::Eio,
            d if d.starts_with("delay") => Action::Delay(d["delay".len()..].parse().map_err(|_| format!("bad delay in {part}"))?),
            _ => return Err(format!("unknown fault action {act}")),
        };
        out.push(Rule { point: point.to_string(), nth: nth.max(1), action });
    }
    Ok(out)
}

fn init_env() {
    ENV_INIT.get_or_init(|| {
        if let Ok(spec) = std::env::var("NMM_FAULT") {
            match parse(&spec) {
                Ok(rules) if !rules.is_empty() => {
                    *GLOBAL.lock().unwrap() = rules.into_iter().map(|r| (r, 0)).collect();
                    ANY.store(true, Ordering::Release);
                }
                Ok(_) => {}
                Err(e) => {
                    use std::io::Write as _;
                    let _ = writeln!(std::io::stderr(), "nmm: ignoring NMM_FAULT: {e}");
                }
            }
        }
    });
}

/// Run `f` with `rules` active for hits on this thread only.
pub fn scoped<R>(rules: Vec<Rule>, f: impl FnOnce() -> R) -> R {
    ANY.store(true, Ordering::Release);
    let prev = LOCAL.with(|l| std::mem::replace(&mut *l.borrow_mut(), rules.into_iter().map(|r| (r, 0)).collect()));
    struct Restore(Option<Vec<(Rule, u64)>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let p = self.0.take().unwrap_or_default();
            LOCAL.with(|l| *l.borrow_mut() = p);
        }
    }
    let _r = Restore(Some(prev));
    f()
}

/// Hits recorded on this thread's scoped rules, by point (tests: was the boundary reached?).
pub fn scoped_hits() -> HashMap<String, u64> {
    LOCAL.with(|l| l.borrow().iter().map(|(r, n)| (r.point.clone(), *n)).collect())
}

pub fn total_hits() -> u64 {
    HITS.load(Ordering::Relaxed)
}

fn fire(a: Action, point: &str) -> std::io::Result<()> {
    match a {
        Action::Kill => {
            {
                use std::io::Write as _;
                // Not `eprintln!`: a failed write to stderr must not turn the kill into a panic.
                let _ = writeln!(std::io::stderr(), "nmm: fault point {point}: SIGKILL");
            }
            #[cfg(unix)]
            // SAFETY: kill(2) on our own pid with a valid signal number; no memory is involved.
            unsafe {
                libc::kill(libc::getpid(), libc::SIGKILL);
            }
            std::process::abort();
        }
        Action::NoSpace => Err(std::io::Error::new(std::io::ErrorKind::StorageFull, format!("injected ENOSPC at {point}"))),
        Action::Eio => Err(std::io::Error::other(format!("injected EIO at {point}"))),
        Action::Delay(ms) => {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            Ok(())
        }
    }
}

/// A fault boundary. It returns `Ok` unless a configured rule fires here.
#[inline]
pub fn hit(point: &'static str) -> std::io::Result<()> {
    init_env();
    if !ANY.load(Ordering::Acquire) {
        return Ok(());
    }
    HITS.fetch_add(1, Ordering::Relaxed);
    let local = LOCAL.with(|l| {
        let mut l = l.borrow_mut();
        let mut act = None;
        for (r, n) in l.iter_mut() {
            if r.point == point {
                *n += 1;
                if *n == r.nth {
                    act = Some(r.action);
                }
            }
        }
        act
    });
    if let Some(a) = local {
        return fire(a, point);
    }
    let global = {
        let mut g = GLOBAL.lock().unwrap();
        let mut act = None;
        for (r, n) in g.iter_mut() {
            if r.point == point {
                *n += 1;
                if *n == r.nth {
                    act = Some(r.action);
                }
            }
        }
        act
    };
    match global {
        Some(a) => fire(a, point),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rules_and_fire_on_the_nth_hit_only() {
        let r = parse("a@2=err, b=kill,c@3=eio").unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].nth, r[0].action), (2, Action::NoSpace));
        assert_eq!((r[1].nth, r[1].action), (1, Action::Kill));
        assert!(parse("x=explode").is_err());
        assert_eq!(parse("d@4=delay250").unwrap()[0].action, Action::Delay(250));
        assert!(parse("d=delayx").is_err());
        scoped(vec![Rule { point: "t.p".into(), nth: 2, action: Action::NoSpace }], || {
            assert!(hit("t.p").is_ok());
            assert_eq!(hit("t.p").unwrap_err().kind(), std::io::ErrorKind::StorageFull);
            assert!(hit("t.p").is_ok());
            assert!(hit("t.other").is_ok());
            assert_eq!(scoped_hits()["t.p"], 3);
        });
        // rules do not leak out of the scope
        assert!(hit("t.p").is_ok());
    }
}
