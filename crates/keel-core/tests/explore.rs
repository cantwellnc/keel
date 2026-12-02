//! Cheap in-Rust bounded model check (methodology rung 6, fast-feedback edition).
//!
//! Exhaustive BFS over every interleaving of commands from two runners plus the
//! server, with a small set of clock values. Each runner remembers the last fence
//! it was given (its possibly stale view), modelling pauses and partitions (A3).
//! Checks P1/P2/P3 and the monitor on every edge. The real thing lives in
//! `formal/veil`; this catches regressions in seconds on every `cargo test`.
//!
//! Extended scope: several `max_reassign` values, clocks straddling every deadline,
//! stale/bogus fences after Expire, re-Lease and Cancel, a per-path issued-fence
//! set, named reachability witnesses and a mutation canary (see the tests below).

use keel_core::*;
use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;

type TransitionFn = fn(&Config, &JobAttempt, &Command) -> Result<JobAttempt, Reject>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct World {
    job: JobAttempt,
    /// Each runner's belief about the fence it holds.
    held: [Option<Fence>; 2],
    /// Number of accepted Complete commands (must be <= 1).
    completions: u8,
    now: Millis,
    /// Bitmask of fences issued on this path (P2: each issued at most once).
    issued: u64,
    /// Ghost: the attempt was cancelled while Running.
    cancelled_from_running: bool,
    /// Ghost: the deadline that an accepted Heartbeat replaced.
    hb_old_deadline: Option<Millis>,
}

const TTL: Millis = 3_000;
/// Just below / at / after the first deadline (3000), and below / at / after a
/// re-leased or heartbeated deadline (6000).
const TIMES: [Millis; 7] = [0, 2_999, 3_000, 3_001, 5_999, 6_000, 6_001];

fn commands(w: &World) -> Vec<(Option<usize>, Command)> {
    let mut out = vec![
        (None, Command::DepsResolved { run: true }),
        (None, Command::DepsResolved { run: false }),
        (None, Command::Expire { now: w.now }),
        (None, Command::Cancel),
    ];
    for r in 0..2 {
        out.push((
            Some(r),
            Command::Lease {
                runner: RunnerId(r as u32),
                now: w.now,
            },
        ));
        if let Some(f) = w.held[r] {
            out.push((
                Some(r),
                Command::Start {
                    fence: f,
                    now: w.now,
                },
            ));
            out.push((
                Some(r),
                Command::Heartbeat {
                    fence: f,
                    now: w.now,
                },
            ));
            out.push((
                Some(r),
                Command::Complete {
                    fence: f,
                    conclusion: RunnerConclusion::Success,
                },
            ));
        }
    }
    // A fence that was never issued to anyone (zero, or the next one to be issued).
    for f in [Fence(0), Fence(w.job.next_fence)] {
        out.push((
            None,
            Command::Start {
                fence: f,
                now: w.now,
            },
        ));
        out.push((
            None,
            Command::Heartbeat {
                fence: f,
                now: w.now,
            },
        ));
        out.push((
            None,
            Command::Complete {
                fence: f,
                conclusion: RunnerConclusion::Failure,
            },
        ));
    }
    out
}

#[derive(Clone, Copy, Debug, Default)]
struct Stats {
    states: usize,
    stale_rejections: usize,
    /// R4: Complete with the current fence accepted at now >= expires_at, no Expire first.
    complete_after_deadline: bool,
    stale_complete_after_reassign: bool,
    stale_heartbeat_after_reassign: bool,
    stale_start_after_reassign: bool,
    /// Cancel while Running, then a Complete from the old runner rejected.
    cancel_races_complete: bool,
    /// Expire rejected NotExpired at a time past the pre-Heartbeat deadline.
    expire_races_heartbeat: bool,
    runner_lost: bool,
    skipped: bool,
}

impl Stats {
    fn merge(&mut self, o: &Stats) {
        self.states += o.states;
        self.stale_rejections += o.stale_rejections;
        self.complete_after_deadline |= o.complete_after_deadline;
        self.stale_complete_after_reassign |= o.stale_complete_after_reassign;
        self.stale_heartbeat_after_reassign |= o.stale_heartbeat_after_reassign;
        self.stale_start_after_reassign |= o.stale_start_after_reassign;
        self.cancel_races_complete |= o.cancel_races_complete;
        self.expire_races_heartbeat |= o.expire_races_heartbeat;
        self.runner_lost |= o.runner_lost;
        self.skipped |= o.skipped;
    }
}

fn ensure(cond: bool, msg: impl FnOnce() -> String) -> Result<(), String> {
    if cond {
        Ok(())
    } else {
        Err(msg())
    }
}

fn bit(f: u64) -> u64 {
    // next_fence stays tiny within the bounded depth.
    u32::try_from(f)
        .ok()
        .and_then(|s| 1u64.checked_shl(s))
        .unwrap_or(0)
}

/// State invariants that must hold of every reachable record.
fn check_state(cfg: &Config, j: &JobAttempt) -> Result<(), String> {
    ensure(j.reassigned <= cfg.max_reassign(), || {
        format!("reassigned {} > max {}", j.reassigned, cfg.max_reassign())
    })?;
    if let Some(f) = j.state.current_fence() {
        ensure(f.0 < j.next_fence, || {
            format!("held fence {} >= next_fence {}", f.0, j.next_fence)
        })?;
    }
    Ok(())
}

/// Edge invariants for an accepted `cmd` taking `w.job` to `job`.
fn check_edge(cfg: &Config, w: &World, cmd: &Command, job: &JobAttempt) -> Result<(), String> {
    let old = &w.job;
    keel_core::monitor::check(old, job)
        .map_err(|v| format!("monitor violation {v:?} on {cmd:?}"))?;
    // P3: nothing moves a Done attempt.
    ensure(!old.state.is_done(), || {
        format!("P3: {cmd:?} accepted on Done {:?}", old.state)
    })?;
    // R6: version + 1.
    ensure(job.version == old.version + 1, || {
        format!("R6: version {} -> {}", old.version, job.version)
    })?;
    // P2: next_fence monotone; changes only on Lease, by exactly one, with a fresh fence.
    ensure(job.next_fence >= old.next_fence, || {
        "P2: next_fence decreased".into()
    })?;
    match cmd {
        Command::Lease { .. } => {
            ensure(job.next_fence == old.next_fence + 1, || {
                "P2: Lease did not issue exactly one fence".into()
            })?;
            let f = job.state.current_fence().map(|f| f.0);
            ensure(f == Some(old.next_fence), || {
                format!("P2: Lease issued {f:?}, expected {}", old.next_fence)
            })?;
            ensure(w.issued & bit(old.next_fence) == 0, || {
                format!("P2: fence {} reused on this path", old.next_fence)
            })?;
            ensure(w.issued >> old.next_fence == 0, || {
                "P2: issued fence not strictly increasing".into()
            })?;
        }
        _ => ensure(job.next_fence == old.next_fence, || {
            format!("P2: {cmd:?} changed next_fence")
        })?,
    }
    // P1: a fenced write lands only with the current fence.
    if let Command::Start { fence, .. }
    | Command::Heartbeat { fence, .. }
    | Command::Complete { fence, .. } = cmd
    {
        ensure(old.state.current_fence() == Some(*fence), || {
            format!("P1: {cmd:?} accepted, current {:?}", old.state)
        })?;
        ensure(
            job.state.current_fence() == old.state.current_fence() || job.state.is_done(),
            || format!("P1: fence changed by {cmd:?}"),
        )?;
    }
    // Reassignment counter: +1 only on Expire -> Queued.
    let requeued = matches!(cmd, Command::Expire { .. }) && job.state == State::Queued;
    ensure(
        job.reassigned == old.reassigned + u32::from(requeued),
        || format!("reassigned {} -> {}", old.reassigned, job.reassigned),
    )?;
    // R3: Expire accepted only at/after the deadline.
    if let (
        Command::Expire { now },
        State::Leased { expires_at, .. } | State::Running { expires_at, .. },
    ) = (cmd, old.state)
    {
        ensure(*now >= expires_at, || {
            format!("R3: Expire at {now} < deadline {expires_at}")
        })?;
    }
    // Conclusions come only from their legitimate sources.
    if let State::Done { conclusion } = job.state {
        let ok = match (conclusion, cmd) {
            (Conclusion::Skipped, Command::DepsResolved { run: false }) => true,
            (Conclusion::Cancelled, Command::Cancel) => true,
            (Conclusion::RunnerLost, Command::Expire { .. }) => {
                old.reassigned == cfg.max_reassign()
            }
            (Conclusion::Success | Conclusion::Failure, Command::Complete { .. }) => true,
            _ => false,
        };
        ensure(ok, || {
            format!("conclusion {conclusion:?} via {cmd:?} from {:?}", old.state)
        })?;
    }
    check_state(cfg, job)
}

/// Explore every reachable world to `depth`, checking invariants on every edge.
/// Returns the first violation found, if any.
fn explore_with(depth: usize, cfg: &Config, tr: TransitionFn) -> Result<Stats, String> {
    let init = World {
        job: JobAttempt::new(),
        held: [None, None],
        completions: 0,
        now: 0,
        issued: 0,
        cancelled_from_running: false,
        hb_old_deadline: None,
    };
    let mut seen = HashSet::from([init]);
    let mut q = VecDeque::from([(init, 0usize)]);
    let mut st = Stats::default();

    while let Some((w, d)) = q.pop_front() {
        if d == depth {
            continue;
        }
        // Time advances non-deterministically (A1: only the server's clock matters).
        for &t in TIMES.iter().filter(|&&t| t >= w.now) {
            for (actor, cmd) in commands(&World { now: t, ..w }) {
                match tr(cfg, &w.job, &cmd) {
                    Err(e) => {
                        if e == Reject::StaleFence {
                            st.stale_rejections += 1;
                            if w.job.reassigned > 0 {
                                match cmd {
                                    Command::Complete { .. } => {
                                        st.stale_complete_after_reassign = true
                                    }
                                    Command::Heartbeat { .. } => {
                                        st.stale_heartbeat_after_reassign = true
                                    }
                                    Command::Start { .. } => st.stale_start_after_reassign = true,
                                    _ => {}
                                }
                            }
                        }
                        if matches!(cmd, Command::Complete { .. })
                            && w.cancelled_from_running
                            && w.job.state.is_done()
                        {
                            st.cancel_races_complete = true;
                        }
                        if let (Reject::NotExpired, Command::Expire { now }, Some(old)) =
                            (e, cmd, w.hb_old_deadline)
                        {
                            if now >= old {
                                st.expire_races_heartbeat = true;
                            }
                        }
                    }
                    Ok(job) => {
                        check_edge(cfg, &w, &cmd, &job)?;
                        let mut n = World { job, now: t, ..w };
                        match cmd {
                            Command::Lease { .. } => {
                                if let (Some(r), Some(f)) = (actor, job.state.current_fence()) {
                                    n.held[r] = Some(f);
                                    n.issued |= bit(f.0);
                                }
                                n.hb_old_deadline = None;
                            }
                            Command::Complete { .. } => {
                                n.completions += 1;
                                if let State::Running { expires_at, .. } = w.job.state {
                                    if t >= expires_at {
                                        st.complete_after_deadline = true;
                                    }
                                }
                            }
                            Command::Heartbeat { .. } => {
                                if let State::Leased { expires_at, .. }
                                | State::Running { expires_at, .. } = w.job.state
                                {
                                    n.hb_old_deadline = Some(expires_at);
                                }
                            }
                            Command::Cancel => {
                                n.cancelled_from_running =
                                    matches!(w.job.state, State::Running { .. });
                            }
                            Command::Expire { .. } => n.hb_old_deadline = None,
                            _ => {}
                        }
                        match job.state {
                            State::Done {
                                conclusion: Conclusion::RunnerLost,
                            } => st.runner_lost = true,
                            State::Done {
                                conclusion: Conclusion::Skipped,
                            } => st.skipped = true,
                            _ => {}
                        }
                        ensure(n.completions <= 1, || "two completions accepted".into())?;
                        if seen.insert(n) {
                            q.push_back((n, d + 1));
                        }
                    }
                }
            }
        }
    }
    st.states = seen.len();
    Ok(st)
}

fn explore(depth: usize, cfg: &Config) -> Stats {
    explore_with(depth, cfg, transition).expect("invariant violation")
}

const DEPTH: usize = 14;

/// Union of explorations over max_reassign in {0, 1, 2}; computed once.
fn explore_all() -> &'static Stats {
    static ALL: OnceLock<Stats> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = Stats::default();
        for m in 0..=2 {
            let cfg = Config::new(TTL, m).expect("cfg");
            all.merge(&explore(DEPTH, &cfg));
        }
        all
    })
}

// covers: P1, P2, P3, R2, R4
#[test]
fn bounded_explore_two_runners() {
    let cfg = Config::new(TTL, 1).expect("cfg");
    let stats = explore(8, &cfg);
    let (states, stale) = (stats.states, stats.stale_rejections);
    // Non-vacuity: the search must actually reach states where a stale runner
    // tried to write. Otherwise P1 was never exercised.
    assert!(stale > 0, "vacuous: no stale write was ever attempted");
    assert!(states > 100, "suspiciously small state space: {states}");
}

// covers: P1, P2, P3, R1, R2, R3, R4, R5, R6, L2
#[test]
fn bounded_explore_all_reassign_limits() {
    for m in 0..=2 {
        let cfg = Config::new(TTL, m).expect("cfg");
        let stats = explore(DEPTH, &cfg);
        println!(
            "max_reassign={m} depth={DEPTH} states={} stale={}",
            stats.states, stats.stale_rejections
        );
        assert!(
            stats.states > 1_000,
            "max_reassign={m}: suspiciously small: {}",
            stats.states
        );
        assert!(stats.stale_rejections > 0, "max_reassign={m}: vacuous");
    }
}

/// Witness (false-by-design property): "no completion is ever rejected as stale"
/// must be FALSE. If this ever passes trivially, the explorer has gone blind.
// covers: P1, R2
#[test]
fn witness_stale_completion_is_reachable() {
    let cfg = Config::new(TTL, 1).expect("cfg");
    let stats = explore(6, &cfg);
    assert_ne!(stats.stale_rejections, 0);
}

// covers: R4
#[test]
fn complete_after_deadline_before_expire() {
    assert!(
        explore_all().complete_after_deadline,
        "never accepted a current-fence Complete past its deadline"
    );
}

// covers: P1, R2
#[test]
fn stale_runner_writes_after_reassign() {
    let s = explore_all();
    assert!(
        s.stale_complete_after_reassign,
        "no stale Complete rejected after reassignment"
    );
    assert!(
        s.stale_heartbeat_after_reassign,
        "no stale Heartbeat rejected after reassignment"
    );
    assert!(
        s.stale_start_after_reassign,
        "no stale Start rejected after reassignment"
    );
}

// covers: P3, R5
#[test]
fn cancel_races_complete() {
    assert!(
        explore_all().cancel_races_complete,
        "old runner's Complete after Cancel-while-Running never rejected"
    );
}

// covers: R3
#[test]
fn expire_races_heartbeat() {
    assert!(
        explore_all().expire_races_heartbeat,
        "no Expire rejected NotExpired after a Heartbeat moved the deadline"
    );
}

// covers: L2, R3
#[test]
fn max_reassign_exhausted() {
    assert!(explore_all().runner_lost, "Done RunnerLost never reached");
}

// covers: P3
#[test]
fn skipped_via_deps_resolved_false() {
    assert!(
        explore_all().skipped,
        "Done Skipped never reached via DepsResolved run:false"
    );
}

// covers: P1, R2 (canary mutant: accepts any fence)
fn any_fence(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    let cur = rec.state.current_fence();
    let cmd = match (*cmd, cur) {
        (Command::Start { now, .. }, Some(fence)) => Command::Start { fence, now },
        (Command::Heartbeat { now, .. }, Some(fence)) => Command::Heartbeat { fence, now },
        (Command::Complete { conclusion, .. }, Some(fence)) => {
            Command::Complete { fence, conclusion }
        }
        (c, _) => c,
    };
    transition(cfg, rec, &cmd)
}

fn skip_version_bump(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    transition(cfg, rec, cmd).map(|j| JobAttempt {
        version: rec.version,
        ..j
    })
}

fn done_can_change(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    match (rec.state, cmd) {
        (State::Done { .. }, Command::DepsResolved { run: true }) => Ok(JobAttempt {
            state: State::Queued,
            version: rec.version + 1,
            ..*rec
        }),
        _ => transition(cfg, rec, cmd),
    }
}

fn reuse_fence(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    transition(cfg, rec, cmd).map(|j| match (rec.state, cmd) {
        (State::Queued, Command::Lease { .. }) => JobAttempt {
            next_fence: rec.next_fence,
            ..j
        },
        _ => j,
    })
}

fn ignore_max_reassign(
    cfg: &Config,
    rec: &JobAttempt,
    cmd: &Command,
) -> Result<JobAttempt, Reject> {
    // Pretend the budget is never exhausted: present a fresh counter, then add it back.
    let r = JobAttempt {
        reassigned: 0,
        ..*rec
    };
    transition(cfg, &r, cmd).map(|j| JobAttempt {
        reassigned: j.reassigned + rec.reassigned,
        ..j
    })
}

fn complete_overwrites_cancel(
    cfg: &Config,
    rec: &JobAttempt,
    cmd: &Command,
) -> Result<JobAttempt, Reject> {
    match (rec.state, cmd) {
        (
            State::Done {
                conclusion: Conclusion::Cancelled,
            },
            Command::Complete { conclusion, .. },
        ) => Ok(JobAttempt {
            state: State::Done {
                conclusion: (*conclusion).into(),
            },
            version: rec.version + 1,
            ..*rec
        }),
        _ => transition(cfg, rec, cmd),
    }
}

/// Mutation canary: the explorer must flag every deliberately buggy transition.
/// If any variant survives, the invariant checks are vacuous.
// covers: P1, P2, P3, R2, R6
#[test]
fn mutation_canary_explorer_catches_buggy_transitions() {
    // Control: the real transition is clean at the same depth and config.
    let cfg = Config::new(TTL, 1).expect("cfg");
    assert!(
        explore_with(8, &cfg, transition).is_ok(),
        "control run must pass"
    );
    let mutants: [(&str, TransitionFn); 6] = [
        ("accepts any fence", any_fence),
        ("skips version bump", skip_version_bump),
        ("Done can change", done_can_change),
        ("reuses fences", reuse_fence),
        ("ignores max_reassign", ignore_max_reassign),
        ("Complete overwrites Cancelled", complete_overwrites_cancel),
    ];
    for (name, f) in mutants {
        assert!(
            explore_with(8, &cfg, f).is_err(),
            "mutant survived the explorer: {name}"
        );
    }
}
