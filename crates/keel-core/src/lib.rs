//! Keel's protocol core: Tier 0 (see `docs/METHODOLOGY.md`).
//!
//! Pure, no-IO, no clocks, no randomness, no panics. Time is an input. Every
//! transition is a total function `(&JobAttempt, &Command) -> Result<JobAttempt, Reject>`
//! that the store applies with a single CAS on `version` (spec R6).
//!
//! This crate is the target of Aeneas extraction (`formal/aeneas`) and the
//! implementation side of the Veil refinement proof (`formal/veil`).
#![forbid(unsafe_code)]

pub mod conclusion;
pub mod monitor;
pub mod ready;

/// Monotonic server-side time in milliseconds. Never sourced from a runner (A1).
pub type Millis = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunnerId(pub u32);

/// Fencing token. Strictly increasing per job attempt (P2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fence(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Conclusion {
    Success,
    Failure,
    Cancelled,
    Skipped,
    /// Runner lost more than `max_reassign` times.
    RunnerLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Blocked,
    Queued,
    Leased {
        runner: RunnerId,
        fence: Fence,
        expires_at: Millis,
    },
    Running {
        runner: RunnerId,
        fence: Fence,
        expires_at: Millis,
    },
    Done {
        conclusion: Conclusion,
    },
}

impl State {
    pub fn current_fence(&self) -> Option<Fence> {
        match *self {
            State::Leased { fence, .. } | State::Running { fence, .. } => Some(fence),
            _ => None,
        }
    }
    pub fn is_done(&self) -> bool {
        matches!(self, State::Done { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobAttempt {
    pub state: State,
    /// Next fence to issue (R1). Never decreases.
    pub next_fence: u64,
    /// Number of times a lease has expired and the job was requeued.
    pub reassigned: u32,
    /// CAS version; bumped on every accepted transition.
    pub version: u64,
}

impl JobAttempt {
    pub const fn new() -> Self {
        JobAttempt {
            state: State::Blocked,
            next_fence: 1,
            reassigned: 0,
            version: 0,
        }
    }
}

impl Default for JobAttempt {
    fn default() -> Self {
        Self::new()
    }
}

/// Validated configuration. Construct only via [`Config::new`] (misuse-resistant API).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    lease_ttl: Millis,
    max_reassign: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    LeaseTtlTooShort,
    LeaseTtlTooLong,
    MaxReassignTooLarge,
}

impl Config {
    pub const MIN_LEASE_TTL: Millis = 3_000;
    pub const MAX_LEASE_TTL: Millis = 10 * 60_000;

    pub fn new(lease_ttl: Millis, max_reassign: u32) -> Result<Self, ConfigError> {
        if lease_ttl < Self::MIN_LEASE_TTL {
            return Err(ConfigError::LeaseTtlTooShort);
        }
        if lease_ttl > Self::MAX_LEASE_TTL {
            return Err(ConfigError::LeaseTtlTooLong);
        }
        if max_reassign > 10 {
            return Err(ConfigError::MaxReassignTooLarge);
        }
        Ok(Config {
            lease_ttl,
            max_reassign,
        })
    }
    pub fn lease_ttl(&self) -> Millis {
        self.lease_ttl
    }
    pub fn max_reassign(&self) -> u32 {
        self.max_reassign
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    /// Planner: all `needs` done and `if:` evaluated (P4). `run = false` means skip.
    DepsResolved {
        run: bool,
    },
    Lease {
        runner: RunnerId,
        now: Millis,
    },
    Start {
        fence: Fence,
        now: Millis,
    },
    Heartbeat {
        fence: Fence,
        now: Millis,
    },
    Complete {
        fence: Fence,
        conclusion: RunnerConclusion,
    },
    /// The only clock-driven transition (R3).
    Expire {
        now: Millis,
    },
    Cancel,
}

/// Conclusions a runner is allowed to report. It cannot claim `Skipped`/`RunnerLost`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunnerConclusion {
    Success,
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// Fence is not the current one (R2 / P1). Clock-free.
    StaleFence,
    /// Command not valid in the current state.
    InvalidState,
    /// Expire called before the deadline.
    NotExpired,
    /// Arithmetic overflow (fence or version exhausted). Unreachable in practice;
    /// handled so the function is total and panic-free.
    Overflow,
}

// covers: R1, R2, R3, R4, R5, P1, P2, P3
pub fn transition(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    use State::*;
    let mut next = *rec;
    next.state = match (rec.state, *cmd) {
        // P3: Done is terminal. Nothing moves it.
        (Done { .. }, _) => return Err(Reject::InvalidState),

        (Blocked, Command::DepsResolved { run: true }) => Queued,
        (Blocked, Command::DepsResolved { run: false }) => Done {
            conclusion: Conclusion::Skipped,
        },

        (Queued, Command::Lease { runner, now }) => {
            let fence = Fence(rec.next_fence);
            next.next_fence = rec.next_fence.checked_add(1).ok_or(Reject::Overflow)?;
            Leased {
                runner,
                fence,
                expires_at: deadline(cfg, now)?,
            }
        }

        (Leased { runner, fence, .. }, Command::Start { fence: f, now }) => {
            check_fence(fence, f)?;
            Running {
                runner,
                fence,
                expires_at: deadline(cfg, now)?,
            }
        }

        (Leased { runner, fence, .. }, Command::Heartbeat { fence: f, now }) => {
            check_fence(fence, f)?;
            Leased {
                runner,
                fence,
                expires_at: deadline(cfg, now)?,
            }
        }
        (Running { runner, fence, .. }, Command::Heartbeat { fence: f, now }) => {
            check_fence(fence, f)?;
            Running {
                runner,
                fence,
                expires_at: deadline(cfg, now)?,
            }
        }

        // R4: accepted regardless of deadline as long as the fence is current.
        (
            Running { fence, .. },
            Command::Complete {
                fence: f,
                conclusion,
            },
        ) => {
            check_fence(fence, f)?;
            Done {
                conclusion: conclusion.into(),
            }
        }

        (Leased { expires_at, .. } | Running { expires_at, .. }, Command::Expire { now }) => {
            if now < expires_at {
                return Err(Reject::NotExpired);
            }
            if rec.reassigned >= cfg.max_reassign {
                Done {
                    conclusion: Conclusion::RunnerLost,
                }
            } else {
                next.reassigned = rec.reassigned.checked_add(1).ok_or(Reject::Overflow)?;
                Queued
            }
        }

        // R5: cancellation is a state transition.
        (_, Command::Cancel) => Done {
            conclusion: Conclusion::Cancelled,
        },

        // A fenced command against a state with a different/no fence is stale, not invalid,
        // so runners get one clear signal: "you no longer own this job."
        // Only a holder of the *current* fence gets InvalidState (e.g. Complete before Start).
        (
            s,
            Command::Start { fence: f, .. }
            | Command::Heartbeat { fence: f, .. }
            | Command::Complete { fence: f, .. },
        ) => {
            return Err(if s.current_fence() == Some(f) {
                Reject::InvalidState
            } else {
                Reject::StaleFence
            });
        }
        _ => return Err(Reject::InvalidState),
    };
    next.version = rec.version.checked_add(1).ok_or(Reject::Overflow)?;
    Ok(next)
}

fn check_fence(current: Fence, presented: Fence) -> Result<(), Reject> {
    if current == presented {
        Ok(())
    } else {
        Err(Reject::StaleFence)
    }
}

fn deadline(cfg: &Config, now: Millis) -> Result<Millis, Reject> {
    now.checked_add(cfg.lease_ttl).ok_or(Reject::Overflow)
}

impl From<RunnerConclusion> for Conclusion {
    fn from(c: RunnerConclusion) -> Self {
        match c {
            RunnerConclusion::Success => Conclusion::Success,
            RunnerConclusion::Failure => Conclusion::Failure,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::new(10_000, 2).expect("valid config")
    }

    fn step(r: &JobAttempt, c: Command) -> JobAttempt {
        transition(&cfg(), r, &c).expect("accepted")
    }

    // covers: P1, R2
    #[test]
    fn stale_runner_cannot_complete_after_reassignment() {
        let a = RunnerId(1);
        let b = RunnerId(2);
        let mut r = step(&JobAttempt::new(), Command::DepsResolved { run: true });
        r = step(&r, Command::Lease { runner: a, now: 0 });
        r = step(
            &r,
            Command::Start {
                fence: Fence(1),
                now: 0,
            },
        );
        r = step(&r, Command::Expire { now: 10_000 }); // runner A paused
        r = step(
            &r,
            Command::Lease {
                runner: b,
                now: 10_001,
            },
        );
        let zombie = Command::Complete {
            fence: Fence(1),
            conclusion: RunnerConclusion::Success,
        };
        assert_eq!(transition(&cfg(), &r, &zombie), Err(Reject::StaleFence));
    }

    // covers: R4
    #[test]
    fn late_completion_with_current_fence_is_accepted() {
        let mut r = step(&JobAttempt::new(), Command::DepsResolved { run: true });
        r = step(
            &r,
            Command::Lease {
                runner: RunnerId(1),
                now: 0,
            },
        );
        r = step(
            &r,
            Command::Start {
                fence: Fence(1),
                now: 0,
            },
        );
        let r = step(
            &r,
            Command::Complete {
                fence: Fence(1),
                conclusion: RunnerConclusion::Success,
            },
        );
        assert_eq!(
            r.state,
            State::Done {
                conclusion: Conclusion::Success
            }
        );
    }

    // covers: P3
    #[test]
    fn done_is_terminal() {
        let r = step(&JobAttempt::new(), Command::Cancel);
        assert_eq!(
            transition(&cfg(), &r, &Command::DepsResolved { run: true }),
            Err(Reject::InvalidState)
        );
        assert_eq!(
            transition(&cfg(), &r, &Command::Cancel),
            Err(Reject::InvalidState)
        );
    }

    // covers: (misuse-resistance, rung 2)
    #[test]
    fn config_rejects_illegal_values() {
        assert_eq!(Config::new(10, 1), Err(ConfigError::LeaseTtlTooShort));
        assert_eq!(
            Config::new(10_000, 99),
            Err(ConfigError::MaxReassignTooLarge)
        );
    }

    // covers: L2 (bounded), R3
    #[test]
    fn exhausted_reassignments_end_in_runner_lost() {
        let mut r = step(&JobAttempt::new(), Command::DepsResolved { run: true });
        for i in 0..=2u64 {
            r = step(
                &r,
                Command::Lease {
                    runner: RunnerId(1),
                    now: i * 20_000,
                },
            );
            r = step(
                &r,
                Command::Expire {
                    now: i * 20_000 + 10_000,
                },
            );
        }
        assert_eq!(
            r.state,
            State::Done {
                conclusion: Conclusion::RunnerLost
            }
        );
    }
}
