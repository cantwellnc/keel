//! Store contract (spec section 4, ADR-0003). The only coordinator.
//!
//! Backends: `sqlite` (embedded), `postgres` (HA), then DSQL/Spanner/CockroachDB.
//! A backend is supported only once it passes the linearizability checker under faults.
#![forbid(unsafe_code)]

use keel_core::JobAttempt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AttemptId(pub u128);

#[derive(Debug, PartialEq, Eq)]
pub enum CasError {
    /// Someone else committed first; re-read and re-run `keel_core::transition`.
    VersionConflict {
        current: JobAttempt,
    },
    NotFound,
    Unavailable,
}

/// Requirement A2: `cas` must be strictly serializable.
pub trait Store {
    fn get(&self, id: AttemptId) -> Result<JobAttempt, CasError>;
    /// Commit `next` iff the stored version equals `expected_version`.
    fn cas(&self, id: AttemptId, expected_version: u64, next: JobAttempt) -> Result<(), CasError>;
}
