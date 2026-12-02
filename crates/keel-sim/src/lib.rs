//! Deterministic simulation testing (methodology rungs 9–10) on `turmoil`.
//!
//! Runs real server + runner code against a simulated linearizable store, injects
//! partitions, crashes, pauses, clock drift within ρ, and duplicate/reordered webhooks.
//! Every commit is checked by `keel_core::monitor::check`. Fails if any rare transition
//! in `RARE_TRANSITIONS` was never exercised across the seed set.
#![forbid(unsafe_code)]

pub const RARE_TRANSITIONS: &[&str] = &[
    "complete_after_deadline_before_expire",
    "stale_runner_writes_after_reassign",
    "cancel_races_complete",
    "expire_races_heartbeat",
    "duplicate_delivery",
    "rerun_while_old_attempt_running",
    "concurrency_replace_pending",
    "server_crash_mid_txn",
    "max_reassign_exhausted",
    "store_cas_conflict_between_servers",
];
