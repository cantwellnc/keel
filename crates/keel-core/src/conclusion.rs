//! Run conclusion (P8): a pure function of job conclusions.
//!
//! TODO(conformance): confirm precedence against recorded GHA runs, especially
//! `continue-on-error` jobs (they report success to the run) and the
//! cancelled-vs-failure ordering when both are present.

use crate::Conclusion;

// covers: P8
pub fn run_conclusion(jobs: &[Conclusion]) -> Conclusion {
    if jobs
        .iter()
        .any(|c| matches!(c, Conclusion::Failure | Conclusion::RunnerLost))
    {
        Conclusion::Failure
    } else if jobs.contains(&Conclusion::Cancelled) {
        Conclusion::Cancelled
    } else if !jobs.is_empty() && jobs.iter().all(|c| *c == Conclusion::Skipped) {
        Conclusion::Skipped
    } else {
        Conclusion::Success
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Conclusion::*;

    // covers: P8
    #[test]
    fn failure_dominates() {
        assert_eq!(run_conclusion(&[Success, Cancelled, Failure]), Failure);
        assert_eq!(run_conclusion(&[Success, Skipped]), Success);
        assert_eq!(run_conclusion(&[Skipped, Skipped]), Skipped);
    }
}
