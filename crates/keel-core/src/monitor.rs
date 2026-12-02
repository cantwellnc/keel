//! Runtime monitor (methodology rung 10).
//!
//! Checks a *committed* transition `before -> after` against the invariants the
//! model allows. DST calls this on every store commit. It is independent of
//! `transition` so a bug there isn't masked by reusing it. Will be replaced or
//! cross-checked by the Lean-exported checker.

use crate::{JobAttempt, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// P3
    DoneChanged,
    /// P2
    FenceCounterDecreased,
    /// P2: a newly issued fence must be the old `next_fence`.
    FenceNotFresh,
    /// A fence held in state must have been issued.
    FenceFromFuture,
    /// R6: each commit bumps the version by exactly one.
    VersionNotBumped,
}

// covers: P2, P3, R6
pub fn check(before: &JobAttempt, after: &JobAttempt) -> Result<(), Violation> {
    if before.state.is_done() {
        return Err(Violation::DoneChanged);
    }
    if after.next_fence < before.next_fence {
        return Err(Violation::FenceCounterDecreased);
    }
    if Some(after.version) != before.version.checked_add(1) {
        return Err(Violation::VersionNotBumped);
    }
    if let Some(f) = after.state.current_fence() {
        if f.0 >= after.next_fence {
            return Err(Violation::FenceFromFuture);
        }
        let newly_leased =
            matches!(after.state, State::Leased { .. }) && before.state.current_fence() != Some(f);
        if newly_leased && f.0 != before.next_fence {
            return Err(Violation::FenceNotFresh);
        }
    }
    Ok(())
}
