//! Property tests for `keel-core` (methodology rung 12).
//!
//! Design notes:
//!
//! * States are never built as arbitrary structs. Every state a property looks at is
//!   *reachable*: it is produced by applying a random sequence of commands through
//!   `transition` (rejected commands leave the state alone, accepted ones advance it).
//!   Commands are described symbolically ([`Op`]) and resolved against the current state,
//!   so stale / future / zero / `u64::MAX` fences and `now` values near deadlines and near
//!   `u64::MAX` all occur with useful frequency.
//! * Main properties have a deliberately false *twin* (`twin_*`). A twin asserts that a
//!   search for a counterexample to a false claim succeeds; if a twin ever fails, the
//!   generator has gone blind and the corresponding property is vacuous.
//! * No failure persistence files are written (`failure_persistence: None`).

use keel_core::conclusion::run_conclusion;
use keel_core::monitor::{self, Violation};
use keel_core::ready::{ready, Readiness, StatusGate};
use keel_core::{
    transition, Command, Conclusion, Config, ConfigError, Fence, JobAttempt, Millis, Reject,
    RunnerConclusion, RunnerId, State,
};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config as ProptestConfig, RngAlgorithm, TestRng, TestRunner};

/// Cases per property. Overridable with `PROPTEST_CASES`.
const CASES: u32 = 512;

fn pcfg() -> ProptestConfig {
    ProptestConfig {
        cases: CASES,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

// ---------------------------------------------------------------------------------------
// Generators
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum FenceArg {
    /// The fence currently held in state (or the last issued one if none is held).
    Current,
    /// The fence that would be issued next (a "future" fence).
    Next,
    /// One below the current fence.
    Prev,
    Zero,
    Max,
    Abs(u64),
}

#[derive(Clone, Copy, Debug)]
enum TimeArg {
    /// The simulated server clock.
    Clock,
    /// `expires_at + offset` (or the clock if no deadline is held).
    AtDeadline(i8),
    /// `u64::MAX - k`.
    NearMax(u8),
    Zero,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    DepsResolved(bool),
    Lease(u32, TimeArg),
    Start(FenceArg, TimeArg),
    Heartbeat(FenceArg, TimeArg),
    Complete(FenceArg, RunnerConclusion),
    Expire(TimeArg),
    Cancel,
}

#[derive(Clone, Copy, Debug)]
struct Op {
    /// Clock advance before this op (saturating).
    dt: u64,
    kind: Kind,
}

#[derive(Clone, Debug)]
struct Scenario {
    cfg: Config,
    ops: Vec<Op>,
}

fn fence_arg() -> impl Strategy<Value = FenceArg> {
    prop_oneof![
        8 => Just(FenceArg::Current),
        1 => Just(FenceArg::Next),
        2 => Just(FenceArg::Prev),
        1 => Just(FenceArg::Zero),
        1 => Just(FenceArg::Max),
        2 => (0u64..8).prop_map(FenceArg::Abs),
    ]
}

fn time_arg() -> impl Strategy<Value = TimeArg> {
    prop_oneof![
        6 => Just(TimeArg::Clock),
        4 => (-2i8..=2).prop_map(TimeArg::AtDeadline),
        1 => (0u8..3).prop_map(TimeArg::NearMax),
        1 => Just(TimeArg::Zero),
    ]
}

fn runner_conclusion() -> impl Strategy<Value = RunnerConclusion> {
    prop_oneof![
        Just(RunnerConclusion::Success),
        Just(RunnerConclusion::Failure)
    ]
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        3 => Just(Kind::DepsResolved(true)),
        1 => Just(Kind::DepsResolved(false)),
        6 => (0u32..3, time_arg()).prop_map(|(r, t)| Kind::Lease(r, t)),
        5 => (fence_arg(), time_arg()).prop_map(|(f, t)| Kind::Start(f, t)),
        4 => (fence_arg(), time_arg()).prop_map(|(f, t)| Kind::Heartbeat(f, t)),
        3 => (fence_arg(), runner_conclusion()).prop_map(|(f, c)| Kind::Complete(f, c)),
        5 => time_arg().prop_map(Kind::Expire),
        1 => Just(Kind::Cancel),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    let dt = prop_oneof![
        4 => Just(0u64),
        4 => 1u64..=5_000,
        3 => 5_000u64..=30_000,
        1 => Just(u64::MAX / 2),
    ];
    (dt, kind()).prop_map(|(dt, kind)| Op { dt, kind })
}

fn valid_config() -> impl Strategy<Value = Config> {
    let ttl = prop_oneof![
        1 => Just(Config::MIN_LEASE_TTL),
        1 => Just(Config::MAX_LEASE_TTL),
        4 => Config::MIN_LEASE_TTL..=Config::MAX_LEASE_TTL,
    ];
    let max_reassign = prop_oneof![3 => 0u32..=2, 1 => 0u32..=10];
    (ttl, max_reassign).prop_map(|(t, m)| Config::new(t, m).expect("generated config is valid"))
}

fn scenario() -> impl Strategy<Value = Scenario> {
    (valid_config(), proptest::collection::vec(op(), 0..48))
        .prop_map(|(cfg, ops)| Scenario { cfg, ops })
}

// ---------------------------------------------------------------------------------------
// Running scenarios
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Step {
    before: JobAttempt,
    cmd: Command,
    /// Simulated server clock when the command was issued.
    clock: Millis,
    res: Result<JobAttempt, Reject>,
}

#[derive(Clone, Debug)]
struct Trace {
    cfg: Config,
    steps: Vec<Step>,
    last: JobAttempt,
}

impl Trace {
    /// Every reachable state visited, including the final one.
    fn states(&self) -> Vec<JobAttempt> {
        let mut v: Vec<JobAttempt> = self.steps.iter().map(|s| s.before).collect();
        v.push(self.last);
        v
    }
}

fn deadline_of(state: &State) -> Option<Millis> {
    match *state {
        State::Leased { expires_at, .. } | State::Running { expires_at, .. } => Some(expires_at),
        _ => None,
    }
}

fn resolve_fence(a: FenceArg, rec: &JobAttempt) -> Fence {
    let cur = rec
        .state
        .current_fence()
        .map_or(rec.next_fence.saturating_sub(1), |f| f.0);
    Fence(match a {
        FenceArg::Current => cur,
        FenceArg::Next => rec.next_fence,
        FenceArg::Prev => cur.saturating_sub(1),
        FenceArg::Zero => 0,
        FenceArg::Max => u64::MAX,
        FenceArg::Abs(n) => n,
    })
}

fn resolve_time(a: TimeArg, rec: &JobAttempt, clock: Millis) -> Millis {
    match a {
        TimeArg::Clock => clock,
        TimeArg::AtDeadline(o) => {
            let d = deadline_of(&rec.state).unwrap_or(clock);
            if o >= 0 {
                d.saturating_add(u64::from(o.unsigned_abs()))
            } else {
                d.saturating_sub(u64::from(o.unsigned_abs()))
            }
        }
        TimeArg::NearMax(k) => u64::MAX - u64::from(k),
        TimeArg::Zero => 0,
    }
}

fn resolve(k: Kind, rec: &JobAttempt, clock: Millis) -> Command {
    match k {
        Kind::DepsResolved(run) => Command::DepsResolved { run },
        Kind::Lease(r, t) => Command::Lease {
            runner: RunnerId(r),
            now: resolve_time(t, rec, clock),
        },
        Kind::Start(f, t) => Command::Start {
            fence: resolve_fence(f, rec),
            now: resolve_time(t, rec, clock),
        },
        Kind::Heartbeat(f, t) => Command::Heartbeat {
            fence: resolve_fence(f, rec),
            now: resolve_time(t, rec, clock),
        },
        Kind::Complete(f, c) => Command::Complete {
            fence: resolve_fence(f, rec),
            conclusion: c,
        },
        Kind::Expire(t) => Command::Expire {
            now: resolve_time(t, rec, clock),
        },
        Kind::Cancel => Command::Cancel,
    }
}

fn run(sc: &Scenario) -> Trace {
    let mut rec = JobAttempt::new();
    let mut clock: Millis = 0;
    let mut steps = Vec::with_capacity(sc.ops.len());
    for o in &sc.ops {
        clock = clock.saturating_add(o.dt);
        let cmd = resolve(o.kind, &rec, clock);
        let res = transition(&sc.cfg, &rec, &cmd);
        steps.push(Step {
            before: rec,
            cmd,
            clock,
            res,
        });
        if let Ok(n) = res {
            rec = n;
        }
    }
    Trace {
        cfg: sc.cfg,
        steps,
        last: rec,
    }
}

/// Run a scenario, then force the state to terminal with `Cancel` if it is not already Done.
fn run_to_done(sc: &Scenario) -> (Trace, JobAttempt) {
    let t = run(sc);
    let done = if t.last.state.is_done() {
        t.last
    } else {
        transition(&t.cfg, &t.last, &Command::Cancel)
            .expect("Cancel is accepted from every non-Done state")
    };
    (t, done)
}

fn fence_of(cmd: &Command) -> Option<Fence> {
    match *cmd {
        Command::Start { fence, .. }
        | Command::Heartbeat { fence, .. }
        | Command::Complete { fence, .. } => Some(fence),
        _ => None,
    }
}

fn with_now(cmd: &Command, now: Millis) -> Command {
    match *cmd {
        Command::Start { fence, .. } => Command::Start { fence, now },
        Command::Heartbeat { fence, .. } => Command::Heartbeat { fence, now },
        Command::Lease { runner, .. } => Command::Lease { runner, now },
        Command::Expire { .. } => Command::Expire { now },
        other => other,
    }
}

fn bump(rec: &JobAttempt, state: State) -> JobAttempt {
    JobAttempt {
        state,
        version: rec.version + 1,
        ..*rec
    }
}

fn dl(cfg: &Config, now: Millis) -> Result<Millis, Reject> {
    now.checked_add(cfg.lease_ttl()).ok_or(Reject::Overflow)
}

/// Independent oracle for the outcome of a *fenced* command (Start/Heartbeat/Complete),
/// written from the SPEC (R2, P1, P3) and the documented InvalidState/StaleFence split.
fn oracle_fenced(cfg: &Config, rec: &JobAttempt, cmd: &Command) -> Result<JobAttempt, Reject> {
    let f = fence_of(cmd).expect("fenced command");
    if rec.state.is_done() {
        return Err(Reject::InvalidState);
    }
    if rec.state.current_fence() != Some(f) {
        return Err(Reject::StaleFence);
    }
    match (rec.state, *cmd) {
        (State::Leased { runner, fence, .. }, Command::Start { now, .. }) => Ok(bump(
            rec,
            State::Running {
                runner,
                fence,
                expires_at: dl(cfg, now)?,
            },
        )),
        (State::Leased { runner, fence, .. }, Command::Heartbeat { now, .. }) => Ok(bump(
            rec,
            State::Leased {
                runner,
                fence,
                expires_at: dl(cfg, now)?,
            },
        )),
        (State::Running { runner, fence, .. }, Command::Heartbeat { now, .. }) => Ok(bump(
            rec,
            State::Running {
                runner,
                fence,
                expires_at: dl(cfg, now)?,
            },
        )),
        (State::Running { .. }, Command::Complete { conclusion, .. }) => Ok(bump(
            rec,
            State::Done {
                conclusion: conclusion.into(),
            },
        )),
        // Holder of the current fence, wrong state (e.g. Complete before Start).
        _ => Err(Reject::InvalidState),
    }
}

// ---------------------------------------------------------------------------------------
// Twin helper: a false claim must be falsifiable by the generator
// ---------------------------------------------------------------------------------------

/// Asserts that `claim` (known to be false by design) is refuted by some generated value.
/// Deterministic RNG so the result is stable.
fn assert_falsifiable<S: Strategy>(name: &str, strategy: S, claim: impl Fn(&S::Value) -> bool) {
    let config = ProptestConfig {
        cases: 4096,
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let result = runner.run(&strategy, |v| {
        prop_assert!(claim(&v), "claim refuted");
        Ok(())
    });
    assert!(
        result.is_err(),
        "vacuous: false claim `{name}` was never refuted"
    );
}

// ---------------------------------------------------------------------------------------
// Generator coverage (non-vacuity of the reachable-state generator itself)
// ---------------------------------------------------------------------------------------

// covers: P1, P2, P3, R1, R3, R4, R5
#[test]
fn generator_reaches_every_state_kind_and_conclusion() {
    let mut runner =
        TestRunner::new_with_rng(pcfg(), TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let strat = scenario();
    let (mut blocked, mut queued, mut leased, mut running) = (false, false, false, false);
    let mut done = std::collections::HashSet::new();
    let (mut stale, mut invalid, mut not_expired, mut overflow) = (false, false, false, false);
    let (mut late_complete, mut requeued) = (false, false);
    for _ in 0..2000 {
        let sc = strat.new_tree(&mut runner).expect("tree").current();
        let t = run(&sc);
        for s in t.states() {
            match s.state {
                State::Blocked => blocked = true,
                State::Queued => queued = true,
                State::Leased { .. } => leased = true,
                State::Running { .. } => running = true,
                State::Done { conclusion } => {
                    done.insert(conclusion);
                }
            }
        }
        for s in &t.steps {
            match s.res {
                Err(Reject::StaleFence) => stale = true,
                Err(Reject::InvalidState) => invalid = true,
                Err(Reject::NotExpired) => not_expired = true,
                Err(Reject::Overflow) => overflow = true,
                Ok(n) => {
                    if n.reassigned > s.before.reassigned {
                        requeued = true;
                    }
                    if let (State::Running { expires_at, .. }, Command::Complete { .. }) =
                        (s.before.state, s.cmd)
                    {
                        if s.clock >= expires_at {
                            late_complete = true;
                        }
                    }
                }
            }
        }
    }
    assert!(
        blocked && queued && leased && running,
        "missing a non-terminal state kind"
    );
    for c in [
        Conclusion::Success,
        Conclusion::Failure,
        Conclusion::Cancelled,
        Conclusion::Skipped,
        Conclusion::RunnerLost,
    ] {
        assert!(done.contains(&c), "never reached Done({c:?})");
    }
    assert!(
        stale && invalid && not_expired && overflow,
        "missing a rejection kind"
    );
    assert!(late_complete, "never produced an accepted late completion");
    assert!(requeued, "never produced a requeue");
}

// ---------------------------------------------------------------------------------------
// P1 / R2: fenced single-writer
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(pcfg())]

    // covers: P1, R2
    #[test]
    fn p1_fenced_commands_follow_the_fence_rule(sc in scenario()) {
        let t = run(&sc);
        for s in &t.steps {
            // Purity: re-running gives the same answer and leaves the input untouched.
            let snapshot = s.before;
            let again = transition(&t.cfg, &s.before, &s.cmd);
            prop_assert_eq!(again, s.res);
            prop_assert_eq!(s.before, snapshot, "transition mutated its input");
            if s.res.is_err() {
                prop_assert_eq!(s.before, snapshot);
            }
            if let Some(f) = fence_of(&s.cmd) {
                // Exact guarantee:
                //   Done                          -> InvalidState (P3 wins)
                //   fence != current (or none)    -> StaleFence
                //   fence == current, wrong state -> InvalidState
                //   fence == current, right state -> accepted (or Overflow of now + ttl)
                prop_assert_eq!(s.res, oracle_fenced(&t.cfg, &s.before, &s.cmd));
                if s.res.is_ok() {
                    prop_assert_eq!(s.before.state.current_fence(), Some(f), "accepted write without the current fence");
                }
                if !s.before.state.is_done() && s.before.state.current_fence() != Some(f) {
                    prop_assert_eq!(s.res, Err(Reject::StaleFence));
                }
            }
        }
    }

    // covers: P1, R2
    #[test]
    fn r2_stale_fence_rejection_uses_no_clock(
        sc in scenario(),
        now1 in prop_oneof![Just(0u64), Just(u64::MAX), any::<u64>()],
        now2 in prop_oneof![Just(0u64), Just(u64::MAX), any::<u64>()],
        pick in 0usize..3,
        delta in 1u64..4,
    ) {
        let t = run(&sc);
        for st in t.states() {
            if st.state.is_done() {
                continue;
            }
            // A fence that is guaranteed not to be the current one.
            let stale = match st.state.current_fence() {
                Some(Fence(f)) => Fence(f.wrapping_add(delta)),
                None => Fence(delta - 1),
            };
            let cmd = match pick {
                0 => Command::Start { fence: stale, now: now1 },
                1 => Command::Heartbeat { fence: stale, now: now1 },
                _ => Command::Complete { fence: stale, conclusion: RunnerConclusion::Success },
            };
            let before = st;
            let r1 = transition(&t.cfg, &st, &cmd);
            let r2 = transition(&t.cfg, &st, &with_now(&cmd, now2));
            prop_assert_eq!(r1, Err(Reject::StaleFence));
            prop_assert_eq!(r2, Err(Reject::StaleFence));
            prop_assert_eq!(st, before);
        }
    }
}

// covers: P1, R2
#[test]
fn twin_p1_current_fence_holder_can_still_be_rejected() {
    // False claim: "a command carrying the current fence is never rejected".
    // Complete before Start (and similar) is InvalidState, so this must be refuted.
    assert_falsifiable("current fence never rejected", scenario(), |sc| {
        let t = run(sc);
        t.steps.iter().all(|s| match fence_of(&s.cmd) {
            Some(f) if s.before.state.current_fence() == Some(f) => s.res.is_ok(),
            _ => true,
        })
    });
}

// covers: P1, R2
#[test]
fn twin_p1_stale_fences_are_actually_generated() {
    // False claim: "no command is ever rejected as StaleFence".
    assert_falsifiable("no StaleFence", scenario(), |sc| {
        run(sc)
            .steps
            .iter()
            .all(|s| s.res != Err(Reject::StaleFence))
    });
}

// ---------------------------------------------------------------------------------------
// P2: fence monotonicity, version discipline
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(pcfg())]

    // covers: P2, R1, R6
    #[test]
    fn p2_fences_strictly_increase_and_version_bumps_by_one(sc in scenario()) {
        let t = run(&sc);
        let mut issued: Vec<u64> = Vec::new();
        for s in &t.steps {
            let Ok(after) = s.res else { continue };
            let before = s.before;
            prop_assert_eq!(after.version, before.version + 1, "version must bump by exactly 1");
            prop_assert!(after.next_fence >= before.next_fence, "next_fence decreased");
            match (&s.cmd, after.state) {
                (Command::Lease { .. }, State::Leased { fence, .. }) => {
                    prop_assert_eq!(fence.0, before.next_fence, "lease must issue next_fence");
                    prop_assert_eq!(after.next_fence, before.next_fence + 1);
                    issued.push(fence.0);
                }
                _ => {
                    prop_assert_eq!(after.next_fence, before.next_fence, "only Lease issues fences");
                }
            }
            // A fence held in state was issued, hence is below next_fence.
            if let Some(f) = after.state.current_fence() {
                prop_assert!(f.0 < after.next_fence);
            }
        }
        // Strictly increasing implies never issued twice.
        prop_assert!(issued.windows(2).all(|w| w[0] < w[1]), "issued fences not strictly increasing: {:?}", issued);
        let mut dedup = issued.clone();
        dedup.sort_unstable();
        dedup.dedup();
        prop_assert_eq!(dedup.len(), issued.len());
        // The counter equals 1 + number of fences issued.
        prop_assert_eq!(t.last.next_fence, 1 + issued.len() as u64);
        // Rejected commands never move version.
        prop_assert_eq!(t.last.version, t.steps.iter().filter(|s| s.res.is_ok()).count() as u64);
    }
}

// covers: P2
#[test]
fn twin_p2_multiple_fences_are_issued_per_attempt() {
    // False claim: "an attempt never issues more than one fence" (reassignment re-leases).
    assert_falsifiable("at most one fence", scenario(), |sc| {
        run(sc).last.next_fence <= 2
    });
}

// covers: P2
#[test]
fn p2_counter_exhaustion_is_rejected_not_wrapped() {
    let cfg = Config::new(10_000, 1).expect("cfg");
    let mut rec = JobAttempt::new();
    rec.state = State::Queued;
    rec.next_fence = u64::MAX;
    let lease = Command::Lease {
        runner: RunnerId(1),
        now: 0,
    };
    assert_eq!(transition(&cfg, &rec, &lease), Err(Reject::Overflow));
    rec.next_fence = u64::MAX - 1;
    let ok = transition(&cfg, &rec, &lease).expect("fence u64::MAX - 1 is issuable");
    assert_eq!(ok.next_fence, u64::MAX);
    assert_eq!(ok.state.current_fence(), Some(Fence(u64::MAX - 1)));
    // Version exhaustion likewise.
    let mut v = JobAttempt::new();
    v.version = u64::MAX;
    assert_eq!(
        transition(&cfg, &v, &Command::Cancel),
        Err(Reject::Overflow)
    );
}

// ---------------------------------------------------------------------------------------
// P3: terminal stability
// ---------------------------------------------------------------------------------------

fn any_command() -> impl Strategy<Value = Command> {
    let fence =
        prop_oneof![Just(0u64), Just(1), Just(2), Just(u64::MAX), any::<u64>()].prop_map(Fence);
    let now = prop_oneof![Just(0u64), Just(u64::MAX), any::<u64>()];
    prop_oneof![
        any::<bool>().prop_map(|run| Command::DepsResolved { run }),
        (any::<u32>(), now.clone()).prop_map(|(r, now)| Command::Lease {
            runner: RunnerId(r),
            now
        }),
        (fence.clone(), now.clone()).prop_map(|(fence, now)| Command::Start { fence, now }),
        (fence.clone(), now.clone()).prop_map(|(fence, now)| Command::Heartbeat { fence, now }),
        (fence, runner_conclusion())
            .prop_map(|(fence, conclusion)| Command::Complete { fence, conclusion }),
        now.prop_map(|now| Command::Expire { now }),
        Just(Command::Cancel),
    ]
}

proptest! {
    #![proptest_config(pcfg())]

    // covers: P3
    #[test]
    fn p3_done_rejects_every_command(
        sc in scenario(),
        cmds in proptest::collection::vec(any_command(), 1..12),
    ) {
        let (t, done) = run_to_done(&sc);
        prop_assert!(done.state.is_done());
        for c in &cmds {
            prop_assert_eq!(transition(&t.cfg, &done, c), Err(Reject::InvalidState));
        }
        // Also: the current fence of the very attempt that just finished is useless.
        // (Done holds no fence, so a fenced write is InvalidState, not StaleFence.)
        for f in [0u64, 1, done.next_fence.saturating_sub(1), done.next_fence, u64::MAX] {
            for c in [
                Command::Start { fence: Fence(f), now: 0 },
                Command::Heartbeat { fence: Fence(f), now: 0 },
                Command::Complete { fence: Fence(f), conclusion: RunnerConclusion::Failure },
            ] {
                prop_assert_eq!(transition(&t.cfg, &done, &c), Err(Reject::InvalidState));
            }
        }
    }

    // covers: P3
    #[test]
    fn p3_no_accepted_step_ever_starts_from_done(sc in scenario()) {
        let t = run(&sc);
        let mut seen_done = false;
        for s in &t.steps {
            if s.before.state.is_done() {
                seen_done = true;
                prop_assert_eq!(s.res, Err(Reject::InvalidState));
            }
            if seen_done {
                prop_assert!(s.before.state.is_done(), "left Done");
            }
        }
    }
}

// covers: P3
#[test]
fn twin_p3_done_is_not_only_cancelled() {
    // False claim: "every Done state reached has conclusion Cancelled". Refuting it shows
    // the generator reaches Done through the other paths, so P3 is not tested on one corner.
    assert_falsifiable("Done is always Cancelled", scenario(), |sc| {
        match run(sc).last.state {
            State::Done { conclusion } => conclusion == Conclusion::Cancelled,
            _ => true,
        }
    });
}

// ---------------------------------------------------------------------------------------
// R1 / R3 / R4 / R5
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(pcfg())]

    // covers: R1, P2
    #[test]
    fn r1_lease_issues_next_fence_only_from_queued(
        sc in scenario(),
        runner in any::<u32>(),
        now in prop_oneof![Just(0u64), Just(u64::MAX), Just(u64::MAX - 3_000), Just(u64::MAX - 2_999), any::<u64>()],
    ) {
        let t = run(&sc);
        let cmd = Command::Lease { runner: RunnerId(runner), now };
        for st in t.states() {
            let snapshot = st;
            let res = transition(&t.cfg, &st, &cmd);
            prop_assert_eq!(st, snapshot);
            match st.state {
                State::Queued => match now.checked_add(t.cfg.lease_ttl()) {
                    Some(exp) => {
                        let expected = JobAttempt {
                            state: State::Leased { runner: RunnerId(runner), fence: Fence(st.next_fence), expires_at: exp },
                            next_fence: st.next_fence + 1,
                            version: st.version + 1,
                            ..st
                        };
                        prop_assert_eq!(res, Ok(expected));
                    }
                    None => prop_assert_eq!(res, Err(Reject::Overflow)),
                },
                // Nobody can steal a held lease, and Done is terminal.
                _ => prop_assert_eq!(res, Err(Reject::InvalidState)),
            }
        }
    }

    // covers: R3, L2
    #[test]
    fn r3_expire_semantics_at_every_boundary(sc in scenario()) {
        let t = run(&sc);
        let max = t.cfg.max_reassign();
        for st in t.states() {
            match deadline_of(&st.state) {
                None => {
                    for now in [0, 1, u64::MAX] {
                        prop_assert_eq!(
                            transition(&t.cfg, &st, &Command::Expire { now }),
                            Err(Reject::InvalidState)
                        );
                    }
                }
                Some(d) => {
                    let mut nows = vec![0, d.saturating_sub(1), d, d.saturating_add(1), u64::MAX];
                    nows.sort_unstable();
                    nows.dedup();
                    for now in nows {
                        let snapshot = st;
                        let res = transition(&t.cfg, &st, &Command::Expire { now });
                        prop_assert_eq!(st, snapshot);
                        if now < d {
                            // R1-style: before the deadline nothing happens.
                            prop_assert_eq!(res, Err(Reject::NotExpired));
                        } else if st.reassigned >= max {
                            prop_assert_eq!(res, Ok(bump(&st, State::Done { conclusion: Conclusion::RunnerLost })));
                        } else {
                            let expected = JobAttempt { reassigned: st.reassigned + 1, ..bump(&st, State::Queued) };
                            prop_assert_eq!(res, Ok(expected));
                        }
                    }
                }
            }
        }
    }

    // covers: R3, R1, P2, L2
    #[test]
    fn r3_requeues_until_max_reassign_then_runner_lost(
        cfg in valid_config(),
        t0 in prop_oneof![Just(0u64), 0u64..1_000_000_000],
        starts in proptest::collection::vec(any::<bool>(), 11),
        beats in proptest::collection::vec(0u64..3_000, 11),
    ) {
        let max = cfg.max_reassign();
        let mut rec = JobAttempt::new();
        rec = transition(&cfg, &rec, &Command::DepsResolved { run: true }).expect("deps");
        let mut now = t0;
        for round in 0..=max {
            rec = transition(&cfg, &rec, &Command::Lease { runner: RunnerId(round), now }).expect("lease");
            let fence = Fence(u64::from(round) + 1);
            prop_assert_eq!(rec.state.current_fence(), Some(fence));
            if starts[round as usize] {
                rec = transition(&cfg, &rec, &Command::Start { fence, now }).expect("start");
            }
            // A heartbeat extends the deadline.
            let hb = now + beats[round as usize];
            rec = transition(&cfg, &rec, &Command::Heartbeat { fence, now: hb }).expect("heartbeat");
            let deadline = hb + cfg.lease_ttl();
            prop_assert_eq!(deadline_of(&rec.state), Some(deadline));
            prop_assert_eq!(
                transition(&cfg, &rec, &Command::Expire { now: deadline - 1 }),
                Err(Reject::NotExpired)
            );
            rec = transition(&cfg, &rec, &Command::Expire { now: deadline }).expect("expire at deadline");
            if round < max {
                prop_assert_eq!(rec.state, State::Queued);
                prop_assert_eq!(rec.reassigned, round + 1);
            } else {
                prop_assert_eq!(rec.state, State::Done { conclusion: Conclusion::RunnerLost });
                prop_assert_eq!(rec.reassigned, max, "reassigned must not exceed max_reassign");
            }
            now = deadline;
        }
        // Every lease got a fresh, increasing fence.
        prop_assert_eq!(rec.next_fence, u64::from(max) + 2);
    }

    // covers: R4, P1
    #[test]
    fn r4_current_fence_completion_accepted_at_any_time(sc in scenario()) {
        let t = run(&sc);
        for s in &t.steps {
            if let (State::Running { fence, .. }, Command::Complete { fence: f, conclusion }) = (s.before.state, s.cmd) {
                if f == fence {
                    // Regardless of how far past expires_at the clock is (s.clock), accepted.
                    let expected = bump(&s.before, State::Done { conclusion: conclusion.into() });
                    prop_assert_eq!(s.res, Ok(expected));
                }
            }
        }
        // And directly, for every Running state reached: both conclusions are accepted.
        for st in t.states() {
            if let State::Running { fence, .. } = st.state {
                for c in [RunnerConclusion::Success, RunnerConclusion::Failure] {
                    let res = transition(&t.cfg, &st, &Command::Complete { fence, conclusion: c });
                    prop_assert_eq!(res, Ok(bump(&st, State::Done { conclusion: c.into() })));
                }
            }
        }
    }

    // covers: R5, P3
    #[test]
    fn r5_cancel_from_every_non_done_state(sc in scenario()) {
        let t = run(&sc);
        for st in t.states() {
            let snapshot = st;
            let res = transition(&t.cfg, &st, &Command::Cancel);
            prop_assert_eq!(st, snapshot);
            if st.state.is_done() {
                prop_assert_eq!(res, Err(Reject::InvalidState));
            } else {
                prop_assert_eq!(res, Ok(bump(&st, State::Done { conclusion: Conclusion::Cancelled })));
            }
        }
    }
}

// covers: R4
#[test]
fn r4_completion_far_past_deadline_is_accepted_unit() {
    let cfg = Config::new(Config::MIN_LEASE_TTL, 0).expect("cfg");
    let mut r = JobAttempt::new();
    for c in [
        Command::DepsResolved { run: true },
        Command::Lease {
            runner: RunnerId(1),
            now: 0,
        },
        Command::Start {
            fence: Fence(1),
            now: 0,
        },
    ] {
        r = transition(&cfg, &r, &c).expect("accepted");
    }
    // The server clock is now u64::MAX; no Expire has been committed.
    let done = transition(
        &cfg,
        &r,
        &Command::Complete {
            fence: Fence(1),
            conclusion: RunnerConclusion::Success,
        },
    )
    .expect("late completion with current fence is accepted");
    assert_eq!(
        done.state,
        State::Done {
            conclusion: Conclusion::Success
        }
    );
    // ...but once Expire commits, the same completion is stale/invalid (here: Done -> InvalidState,
    // and after re-lease -> StaleFence, covered by the unit test in src/lib.rs).
    let expired = transition(&cfg, &r, &Command::Expire { now: u64::MAX }).expect("expire");
    assert_eq!(
        expired.state,
        State::Done {
            conclusion: Conclusion::RunnerLost
        }
    );
}

// covers: R4
#[test]
fn twin_r4_late_completions_are_reachable() {
    // False claim: "no accepted Complete is ever late (clock >= expires_at, no Expire committed)".
    assert_falsifiable("no late completion", scenario(), |sc| {
        run(sc).steps.iter().all(|s| {
            !matches!(
                (s.before.state, s.cmd, s.res),
                (State::Running { expires_at, .. }, Command::Complete { .. }, Ok(_)) if s.clock >= expires_at
            )
        })
    });
}

// covers: R3, L2
#[test]
fn twin_r3_runner_lost_and_not_expired_are_reachable() {
    // False claim: "Expire never yields RunnerLost".
    assert_falsifiable("Expire never RunnerLost", scenario(), |sc| {
        run(sc).steps.iter().all(|s| {
            !matches!((s.cmd, s.res), (Command::Expire { .. }, Ok(n)) if n.state == State::Done { conclusion: Conclusion::RunnerLost })
        })
    });
    // False claim: "Expire is never rejected as NotExpired".
    assert_falsifiable("Expire never NotExpired", scenario(), |sc| {
        run(sc)
            .steps
            .iter()
            .all(|s| s.res != Err(Reject::NotExpired))
    });
}

// covers: R5
#[test]
fn twin_r5_cancel_is_accepted_from_leased_and_running() {
    // False claim: "Cancel is never accepted from a Leased/Running state".
    assert_falsifiable("Cancel only from Blocked/Queued", scenario(), |sc| {
        run(sc).steps.iter().all(|s| {
            !(matches!(s.cmd, Command::Cancel)
                && matches!(s.before.state, State::Leased { .. } | State::Running { .. })
                && s.res.is_ok())
        })
    });
}

// ---------------------------------------------------------------------------------------
// Monitor / transition agreement, and monitor violation detection
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(pcfg())]

    // covers: P2, P3, R6
    #[test]
    fn monitor_accepts_every_accepted_transition(sc in scenario()) {
        let t = run(&sc);
        for s in &t.steps {
            if let Ok(after) = s.res {
                prop_assert_eq!(monitor::check(&s.before, &after), Ok(()), "monitor rejected {:?}", s.cmd);
            }
        }
    }

    // covers: P2, P3, R6
    #[test]
    fn monitor_rejects_corrupted_commits(sc in scenario(), skew in 2u64..1000) {
        let t = run(&sc);
        for s in &t.steps {
            let Ok(after) = s.res else { continue };
            // Version skipped ahead or not bumped.
            let mut bad = after;
            bad.version = after.version + skew;
            prop_assert_eq!(monitor::check(&s.before, &bad), Err(Violation::VersionNotBumped));
            bad.version = s.before.version;
            prop_assert_eq!(monitor::check(&s.before, &bad), Err(Violation::VersionNotBumped));
            // Fence counter rolled back.
            if s.before.next_fence > 0 {
                let mut bad = after;
                bad.next_fence = s.before.next_fence - 1;
                prop_assert_eq!(monitor::check(&s.before, &bad), Err(Violation::FenceCounterDecreased));
            }
        }
        // Any commit out of a Done state is a violation, whatever the "after" is.
        let (_, done) = run_to_done(&sc);
        let mut after = done;
        after.version += 1;
        prop_assert_eq!(monitor::check(&done, &after), Err(Violation::DoneChanged));
    }
}

fn rec(state: State, next_fence: u64, version: u64) -> JobAttempt {
    JobAttempt {
        state,
        next_fence,
        reassigned: 0,
        version,
    }
}

const R1: RunnerId = RunnerId(1);

// covers: P3
#[test]
fn monitor_violation_done_changed() {
    let before = rec(
        State::Done {
            conclusion: Conclusion::Success,
        },
        2,
        3,
    );
    // Otherwise perfectly valid commit (version bumped, counter unchanged).
    let after = rec(
        State::Done {
            conclusion: Conclusion::Failure,
        },
        2,
        4,
    );
    assert_eq!(monitor::check(&before, &after), Err(Violation::DoneChanged));
    let after = rec(State::Queued, 2, 4);
    assert_eq!(monitor::check(&before, &after), Err(Violation::DoneChanged));
    // Control: the same commit from a non-Done state passes.
    let before = rec(State::Queued, 2, 3);
    assert_eq!(
        monitor::check(
            &before,
            &rec(
                State::Done {
                    conclusion: Conclusion::Cancelled
                },
                2,
                4
            )
        ),
        Ok(())
    );
}

// covers: P2
#[test]
fn monitor_violation_fence_counter_decreased() {
    let before = rec(State::Queued, 5, 1);
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 4, 2)),
        Err(Violation::FenceCounterDecreased)
    );
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 0, 2)),
        Err(Violation::FenceCounterDecreased)
    );
    // Boundary: equal is fine.
    assert_eq!(monitor::check(&before, &rec(State::Queued, 5, 2)), Ok(()));
}

// covers: R6
#[test]
fn monitor_violation_version_not_bumped() {
    let before = rec(State::Queued, 1, 7);
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 1, 7)),
        Err(Violation::VersionNotBumped)
    );
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 1, 9)),
        Err(Violation::VersionNotBumped)
    );
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 1, 6)),
        Err(Violation::VersionNotBumped)
    );
    assert_eq!(monitor::check(&before, &rec(State::Queued, 1, 8)), Ok(()));
    // Version exhausted before: no valid successor exists.
    let before = rec(State::Queued, 1, u64::MAX);
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 1, 0)),
        Err(Violation::VersionNotBumped)
    );
    assert_eq!(
        monitor::check(&before, &rec(State::Queued, 1, u64::MAX)),
        Err(Violation::VersionNotBumped)
    );
}

// covers: P2
#[test]
fn monitor_violation_fence_from_future() {
    let before = rec(State::Queued, 5, 0);
    // Fence 5 was never issued (next_fence is still 5 afterwards).
    let running = |f: u64| State::Running {
        runner: R1,
        fence: Fence(f),
        expires_at: 10,
    };
    assert_eq!(
        monitor::check(&before, &rec(running(5), 5, 1)),
        Err(Violation::FenceFromFuture)
    );
    assert_eq!(
        monitor::check(&before, &rec(running(9), 5, 1)),
        Err(Violation::FenceFromFuture)
    );
    assert_eq!(
        monitor::check(&before, &rec(running(u64::MAX), 5, 1)),
        Err(Violation::FenceFromFuture)
    );
    // Boundary: the last issued fence is fine (Running is never "newly leased").
    assert_eq!(monitor::check(&before, &rec(running(4), 5, 1)), Ok(()));
    // Same for Leased holding a never-issued fence when it is a continuing lease.
    let held = rec(
        State::Leased {
            runner: R1,
            fence: Fence(7),
            expires_at: 1,
        },
        7,
        3,
    );
    let after = rec(
        State::Leased {
            runner: R1,
            fence: Fence(7),
            expires_at: 2,
        },
        7,
        4,
    );
    assert_eq!(
        monitor::check(&held, &after),
        Err(Violation::FenceFromFuture)
    );
}

// covers: P2, R1
#[test]
fn monitor_violation_fence_not_fresh() {
    let before = rec(State::Queued, 3, 0);
    let leased = |f: u64| State::Leased {
        runner: R1,
        fence: Fence(f),
        expires_at: 10,
    };
    // A new lease must carry exactly the old next_fence (3), with the counter advanced.
    assert_eq!(
        monitor::check(&before, &rec(leased(1), 4, 1)),
        Err(Violation::FenceNotFresh)
    );
    assert_eq!(
        monitor::check(&before, &rec(leased(2), 4, 1)),
        Err(Violation::FenceNotFresh)
    );
    assert_eq!(
        monitor::check(&before, &rec(leased(5), 10, 1)),
        Err(Violation::FenceNotFresh)
    );
    assert_eq!(monitor::check(&before, &rec(leased(3), 4, 1)), Ok(()));
    // A heartbeat keeps the same fence: not "newly leased", so no freshness requirement.
    let held = rec(leased(2), 5, 1);
    assert_eq!(monitor::check(&held, &rec(leased(2), 5, 2)), Ok(()));
    // But swapping the fence under a held lease is "newly leased" with a non-fresh fence.
    assert_eq!(
        monitor::check(&held, &rec(leased(3), 5, 2)),
        Err(Violation::FenceNotFresh)
    );
}

// covers: P2, P3
#[test]
fn twin_monitor_is_not_vacuous() {
    // False claim: "the monitor accepts any (before, after) pair". Arbitrary pairs of
    // unrelated records must be refuted, or the monitor checks nothing.
    let raw = (0u64..6, 0u64..6, 0u64..6, 0u64..6)
        .prop_map(|(a, b, c, d)| (rec(State::Queued, a, b), rec(State::Queued, c, d)));
    assert_falsifiable("monitor accepts everything", raw, |(b, a)| {
        monitor::check(b, a).is_ok()
    });
}

// ---------------------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------------------

// covers: R3, L4
#[test]
fn config_lease_ttl_exact_boundaries() {
    let min = Config::MIN_LEASE_TTL;
    let max = Config::MAX_LEASE_TTL;
    assert_eq!(min, 3_000);
    assert_eq!(max, 600_000);
    assert_eq!(Config::new(min - 1, 1), Err(ConfigError::LeaseTtlTooShort));
    assert_eq!(Config::new(0, 1), Err(ConfigError::LeaseTtlTooShort));
    assert_eq!(Config::new(min, 1).map(|c| c.lease_ttl()), Ok(min));
    assert_eq!(Config::new(min + 1, 1).map(|c| c.lease_ttl()), Ok(min + 1));
    assert_eq!(Config::new(max - 1, 1).map(|c| c.lease_ttl()), Ok(max - 1));
    assert_eq!(Config::new(max, 1).map(|c| c.lease_ttl()), Ok(max));
    assert_eq!(Config::new(max + 1, 1), Err(ConfigError::LeaseTtlTooLong));
    assert_eq!(Config::new(u64::MAX, 1), Err(ConfigError::LeaseTtlTooLong));
}

// covers: R3, L2
#[test]
fn config_max_reassign_exact_boundaries() {
    for m in 0..=10 {
        assert_eq!(Config::new(10_000, m).map(|c| c.max_reassign()), Ok(m));
    }
    assert_eq!(
        Config::new(10_000, 11),
        Err(ConfigError::MaxReassignTooLarge)
    );
    assert_eq!(
        Config::new(10_000, u32::MAX),
        Err(ConfigError::MaxReassignTooLarge)
    );
    // ttl errors take precedence over a too-large max_reassign.
    assert_eq!(Config::new(1, 99), Err(ConfigError::LeaseTtlTooShort));
    assert_eq!(Config::new(u64::MAX, 99), Err(ConfigError::LeaseTtlTooLong));
}

proptest! {
    #![proptest_config(pcfg())]

    // covers: R3, L2, L4
    #[test]
    fn config_new_ok_iff_in_range(
        ttl in prop_oneof![
            Just(0u64), Just(Config::MIN_LEASE_TTL - 1), Just(Config::MIN_LEASE_TTL),
            Just(Config::MIN_LEASE_TTL + 1), Just(Config::MAX_LEASE_TTL - 1),
            Just(Config::MAX_LEASE_TTL), Just(Config::MAX_LEASE_TTL + 1), Just(u64::MAX),
            any::<u64>(), 0u64..=2 * Config::MAX_LEASE_TTL,
        ],
        mr in prop_oneof![Just(0u32), Just(10), Just(11), Just(u32::MAX), any::<u32>(), 0u32..=20],
    ) {
        let r = Config::new(ttl, mr);
        if ttl < Config::MIN_LEASE_TTL {
            prop_assert_eq!(r, Err(ConfigError::LeaseTtlTooShort));
        } else if ttl > Config::MAX_LEASE_TTL {
            prop_assert_eq!(r, Err(ConfigError::LeaseTtlTooLong));
        } else if mr > 10 {
            prop_assert_eq!(r, Err(ConfigError::MaxReassignTooLarge));
        } else {
            let c = r.expect("in range");
            prop_assert_eq!(c.lease_ttl(), ttl);
            prop_assert_eq!(c.max_reassign(), mr);
        }
    }
}

// ---------------------------------------------------------------------------------------
// P4: ready()
// ---------------------------------------------------------------------------------------

fn conclusion() -> impl Strategy<Value = Conclusion> {
    proptest::sample::select(vec![
        Conclusion::Success,
        Conclusion::Failure,
        Conclusion::Cancelled,
        Conclusion::Skipped,
        Conclusion::RunnerLost,
    ])
}

fn gate() -> impl Strategy<Value = StatusGate> {
    proptest::sample::select(vec![
        StatusGate::ImplicitSuccess,
        StatusGate::Always,
        StatusGate::Explicit,
    ])
}

fn needs() -> impl Strategy<Value = Vec<Option<Conclusion>>> {
    proptest::collection::vec(
        prop_oneof![1 => Just(None), 4 => conclusion().prop_map(Some)],
        0..7,
    )
}

fn done_needs() -> impl Strategy<Value = Vec<Option<Conclusion>>> {
    proptest::collection::vec(conclusion().prop_map(Some), 0..7)
}

fn with_permutation<T: Clone + std::fmt::Debug + 'static>(
    s: impl Strategy<Value = Vec<T>>,
) -> impl Strategy<Value = (Vec<T>, Vec<T>)> {
    s.prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle()))
}

proptest! {
    #![proptest_config(pcfg())]

    // covers: P4
    #[test]
    fn p4_wait_iff_any_need_is_not_done(n in needs(), g in gate()) {
        prop_assert_eq!(ready(&n, g) == Readiness::Wait, n.iter().any(Option::is_none));
    }

    // covers: P4
    #[test]
    fn p4_implicit_success_never_evaluates_after_bad_need(n in done_needs()) {
        let r = ready(&n, StatusGate::ImplicitSuccess);
        let bad = n.iter().flatten().any(|c| {
            matches!(c, Conclusion::Failure | Conclusion::Cancelled | Conclusion::RunnerLost | Conclusion::Skipped)
        });
        if bad {
            prop_assert_eq!(r, Readiness::Skip);
        }
        // Current behaviour, stated exactly: evaluate iff every need succeeded.
        prop_assert_eq!(r == Readiness::Evaluate, n.iter().flatten().all(|c| *c == Conclusion::Success));
        prop_assert_ne!(r, Readiness::Wait);
    }

    // covers: P4
    #[test]
    fn p4_always_and_explicit_never_skip(n in needs(), g in prop_oneof![Just(StatusGate::Always), Just(StatusGate::Explicit)]) {
        let r = ready(&n, g);
        prop_assert_ne!(r, Readiness::Skip);
        if n.iter().all(Option::is_some) {
            prop_assert_eq!(r, Readiness::Evaluate);
        }
    }

    // covers: P4
    #[test]
    fn p4_ready_is_permutation_invariant((a, b) in with_permutation(needs()), g in gate()) {
        prop_assert_eq!(ready(&a, g), ready(&b, g));
    }
}

// covers: P4
#[test]
fn twin_p4_skip_and_wait_are_reachable() {
    // False claim: "ImplicitSuccess never skips".
    assert_falsifiable("never Skip", (needs(), gate()), |(n, g)| {
        ready(n, *g) != Readiness::Skip
    });
    // False claim: "ready never waits".
    assert_falsifiable("never Wait", (needs(), gate()), |(n, g)| {
        ready(n, *g) != Readiness::Wait
    });
    // False claim: "ready never evaluates".
    assert_falsifiable("never Evaluate", (needs(), gate()), |(n, g)| {
        ready(n, *g) != Readiness::Evaluate
    });
}

// ---------------------------------------------------------------------------------------
// P8: run_conclusion
// ---------------------------------------------------------------------------------------

fn jobs() -> impl Strategy<Value = Vec<Conclusion>> {
    proptest::collection::vec(conclusion(), 0..8)
}

proptest! {
    #![proptest_config(pcfg())]

    // covers: P8
    #[test]
    fn p8_run_conclusion_is_permutation_invariant((a, b) in with_permutation(jobs())) {
        prop_assert_eq!(run_conclusion(&a), run_conclusion(&b));
    }

    // covers: P8
    #[test]
    fn p8_precedence_failure_cancelled_skipped_success(j in jobs()) {
        let has = |c: Conclusion| j.contains(&c);
        let r = run_conclusion(&j);
        if has(Conclusion::Failure) || has(Conclusion::RunnerLost) {
            prop_assert_eq!(r, Conclusion::Failure);
        } else if has(Conclusion::Cancelled) {
            prop_assert_eq!(r, Conclusion::Cancelled);
        } else if !j.is_empty() && j.iter().all(|c| *c == Conclusion::Skipped) {
            prop_assert_eq!(r, Conclusion::Skipped);
        } else {
            prop_assert_eq!(r, Conclusion::Success);
        }
        // The result is always a conclusion a *run* can have (never RunnerLost).
        prop_assert_ne!(r, Conclusion::RunnerLost);
    }
}

// covers: P8
#[test]
fn p8_empty_run_is_success_current_behaviour() {
    // CURRENT BEHAVIOUR, not a spec-mandated one: an empty job list concludes Success.
    // SPEC.md P8 does not say what a run with zero jobs concludes. Needs a spec decision.
    assert_eq!(run_conclusion(&[]), Conclusion::Success);
    assert_eq!(run_conclusion(&[Conclusion::Skipped]), Conclusion::Skipped);
    assert_eq!(
        run_conclusion(&[Conclusion::Skipped, Conclusion::Success]),
        Conclusion::Success
    );
}

// covers: P8
#[test]
fn twin_p8_every_run_conclusion_is_reachable_and_cancel_is_not_dominant() {
    // False claim: "a run containing a Cancelled job is Cancelled" (Failure dominates).
    assert_falsifiable("Cancelled dominates", jobs(), |j| {
        !j.contains(&Conclusion::Cancelled) || run_conclusion(j) == Conclusion::Cancelled
    });
    // False claims that each possible output never occurs.
    for out in [
        Conclusion::Success,
        Conclusion::Failure,
        Conclusion::Cancelled,
        Conclusion::Skipped,
    ] {
        assert_falsifiable("output never occurs", jobs(), |j| run_conclusion(j) != out);
    }
}
