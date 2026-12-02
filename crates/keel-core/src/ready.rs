//! Job readiness (P4): decides when a `Blocked` job may be resolved, given its
//! `needs` and the status-check functions used in its `if:`.
//!
//! GHA semantics: a job's `if:` is implicitly wrapped in `success()` unless it
//! uses a status function (`always()`, `failure()`, `cancelled()`, `success()`).

use crate::Conclusion;

/// Which status function dominates the job's `if:` (computed by `keel-workflow`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusGate {
    /// No status function → implicit `success()`.
    ImplicitSuccess,
    Always,
    /// Expression uses `failure()`; evaluated after needs complete.
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Some need is not yet Done.
    Wait,
    /// Evaluate the `if:` expression with the needs context, then send `DepsResolved`.
    Evaluate,
    /// Skip without evaluating (implicit success() failed).
    Skip,
}

// covers: P4
pub fn ready(needs: &[Option<Conclusion>], gate: StatusGate) -> Readiness {
    if needs.iter().any(Option::is_none) {
        return Readiness::Wait;
    }
    match gate {
        StatusGate::Always | StatusGate::Explicit => Readiness::Evaluate,
        StatusGate::ImplicitSuccess => {
            let all_ok = needs
                .iter()
                .flatten()
                .all(|c| matches!(c, Conclusion::Success | Conclusion::Skipped));
            // GHA: a skipped need also skips dependents under implicit success().
            let any_skipped = needs.iter().flatten().any(|c| *c == Conclusion::Skipped);
            if all_ok && !any_skipped {
                Readiness::Evaluate
            } else {
                Readiness::Skip
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Conclusion::*;

    // covers: P4
    #[test]
    fn waits_until_all_needs_done() {
        assert_eq!(
            ready(&[Some(Success), None], StatusGate::Always),
            Readiness::Wait
        );
    }

    // covers: P4
    #[test]
    fn implicit_success_skips_on_failure() {
        assert_eq!(
            ready(&[Some(Failure)], StatusGate::ImplicitSuccess),
            Readiness::Skip
        );
        assert_eq!(
            ready(&[Some(Failure)], StatusGate::Always),
            Readiness::Evaluate
        );
        assert_eq!(ready(&[], StatusGate::ImplicitSuccess), Readiness::Evaluate);
    }
}
