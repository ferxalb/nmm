//! Publication outcomes (Phase 1.5, R-5): the deterministic part of commit reconciliation.
//!
//! A manifest publication is a conditional create of `manifest/<seq>`. When the create returns
//! an error, the writer does not know whether its manifest was published. It then observes the
//! key and decides. This module holds only the decision: it is a pure function of what was
//! observed, so it can be tested exhaustively without I/O. `Store` performs the observations.
//!
//! Rules (each is a test below):
//! - The key holds a manifest with **our** operation id: published. Its durability must then be
//!   re-established (`Backend::sync_key`) before it counts as committed.
//! - The key holds a manifest with **another** operation id: aborted. Keys are immutable, so
//!   ours can never land there.
//! - The key is absent and the backend's creates settle on return (local filesystem): aborted.
//! - The key is absent on a backend whose requests may still be in flight (object stores): a
//!   negative read is not final. The writer re-drives the *identical* conditional create (same
//!   bytes, same operation id). It is not a blind retry: if the first attempt landed, the
//!   re-drive fails with "exists" and the next observation finds our id. Re-driving is allowed
//!   only within the writer lease, so GC cannot have reclaimed the segments it references.
//! - Anything unreadable, or absent after a re-drive, is indeterminate.

/// What the writer found at `manifest/<seq>` after an ambiguous create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observed {
    /// A valid manifest for this seq carrying our operation id.
    Ours,
    /// A valid manifest for this seq carrying another operation id.
    Theirs,
    /// The key exists but does not decode, or decodes to another seq.
    Unreadable(String),
    /// The read returned "not found".
    Absent,
    /// The read itself failed.
    ReadFailed(String),
}

/// The decision for one observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Our manifest is published; make it durable, then check the GC fence.
    Published,
    /// Definitively not published.
    Aborted(String),
    /// Re-drive the identical conditional create, then observe again.
    Redrive,
    /// Unknown: keep the operation pending and refuse further commits until it resolves.
    Unknown(String),
}

/// Decide from one observation.
///
/// - `settles`: `Backend::create_settles_on_return`.
/// - `lease_ok`: the writer lease has not expired, so the referenced segments are still protected
///   from GC.
/// - `redriven`: the identical create was already re-driven once in this reconciliation.
pub fn decide(obs: &Observed, settles: bool, lease_ok: bool, redriven: bool) -> Decision {
    match obs {
        Observed::Ours => Decision::Published,
        Observed::Theirs => Decision::Aborted("another operation published this sequence number".into()),
        Observed::Unreadable(e) => Decision::Unknown(format!("manifest exists but is unreadable: {e}")),
        Observed::ReadFailed(e) => Decision::Unknown(format!("cannot read the manifest: {e}")),
        Observed::Absent if settles => Decision::Aborted("manifest absent and the failed create has settled".into()),
        Observed::Absent if redriven => Decision::Unknown("manifest absent after re-driving the create".into()),
        Observed::Absent if !lease_ok => {
            Decision::Unknown("manifest absent, a request may be in flight, and the writer lease expired: not re-driven".into())
        }
        Observed::Absent => Decision::Redrive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_observation_maps_to_exactly_the_documented_decision() {
        for settles in [false, true] {
            for lease_ok in [false, true] {
                for redriven in [false, true] {
                    let d = |o: Observed| decide(&o, settles, lease_ok, redriven);
                    assert_eq!(d(Observed::Ours), Decision::Published);
                    assert!(matches!(d(Observed::Theirs), Decision::Aborted(_)));
                    assert!(matches!(
                        d(Observed::Unreadable("x".into())),
                        Decision::Unknown(_)
                    ));
                    assert!(matches!(
                        d(Observed::ReadFailed("x".into())),
                        Decision::Unknown(_)
                    ));
                    let absent = d(Observed::Absent);
                    if settles {
                        assert!(
                            matches!(absent, Decision::Aborted(_)),
                            "local: absent is final"
                        );
                    } else if redriven || !lease_ok {
                        assert!(
                            matches!(absent, Decision::Unknown(_)),
                            "remote: a negative read is never final by itself"
                        );
                    } else {
                        assert_eq!(absent, Decision::Redrive);
                    }
                }
            }
        }
    }

    #[test]
    fn a_negative_remote_read_is_never_an_abort() {
        for lease_ok in [false, true] {
            for redriven in [false, true] {
                assert!(!matches!(
                    decide(&Observed::Absent, false, lease_ok, redriven),
                    Decision::Aborted(_)
                ));
            }
        }
    }
}
