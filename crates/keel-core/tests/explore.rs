//! Cheap in-Rust bounded model check (methodology rung 6, fast-feedback edition).
//!
//! Exhaustive BFS over every interleaving of commands from two runners plus the
//! server, with a small set of clock values. Each runner remembers the last fence
//! it was given (its possibly stale view), modelling pauses and partitions (A3).
//! Checks P1/P2/P3 and the monitor on every edge. The real thing lives in
//! `formal/veil`; this catches regressions in seconds on every `cargo test`.

use keel_core::*;
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct World {
    job: JobAttempt,
    /// Each runner's belief about the fence it holds.
    held: [Option<Fence>; 2],
    /// Number of accepted Complete commands (must be ≤ 1).
    completions: u8,
    now: Millis,
}

const TTL: Millis = 3_000;
const TIMES: [Millis; 3] = [0, 2_999, 3_000];

fn commands(w: &World) -> Vec<(Option<usize>, Command)> {
    let mut out = vec![
        (None, Command::DepsResolved { run: true }),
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
    out
}

/// Explore every reachable world to `depth`. Returns (states visited, rejected stale writes).
fn explore(depth: usize, cfg: &Config) -> (usize, usize) {
    let init = World {
        job: JobAttempt::new(),
        held: [None, None],
        completions: 0,
        now: 0,
    };
    let mut seen = HashSet::from([init]);
    let mut q = VecDeque::from([(init, 0usize)]);
    let mut stale_rejections = 0;

    while let Some((w, d)) = q.pop_front() {
        if d == depth {
            continue;
        }
        // Time advances non-deterministically (A1: only the server's clock matters).
        for &t in TIMES.iter().filter(|&&t| t >= w.now) {
            for (actor, cmd) in commands(&World { now: t, ..w }) {
                match transition(cfg, &w.job, &cmd) {
                    Err(Reject::StaleFence) => stale_rejections += 1,
                    Err(_) => {}
                    Ok(job) => {
                        keel_core::monitor::check(&w.job, &job).expect("monitor violation");
                        let mut n = World { job, now: t, ..w };
                        if let (Some(r), Command::Lease { .. }) = (actor, cmd) {
                            n.held[r] = job.state.current_fence();
                        }
                        if let Command::Complete { fence, .. } = cmd {
                            // P1: only the current fence holder's completion lands.
                            assert_eq!(w.job.state.current_fence(), Some(fence), "P1 violated");
                            n.completions += 1;
                        }
                        assert!(n.completions <= 1, "two completions accepted");
                        if seen.insert(n) {
                            q.push_back((n, d + 1));
                        }
                    }
                }
            }
        }
    }
    (seen.len(), stale_rejections)
}

// covers: P1, P2, P3, R2, R4
#[test]
fn bounded_explore_two_runners() {
    let cfg = Config::new(TTL, 1).expect("cfg");
    let (states, stale) = explore(8, &cfg);
    // Non-vacuity: the search must actually reach states where a stale runner
    // tried to write. Otherwise P1 was never exercised.
    assert!(stale > 0, "vacuous: no stale write was ever attempted");
    assert!(states > 100, "suspiciously small state space: {states}");
}

/// Witness (false-by-design property): "no completion is ever rejected as stale"
/// must be FALSE. If this ever passes trivially, the explorer has gone blind.
#[test]
fn witness_stale_completion_is_reachable() {
    let cfg = Config::new(TTL, 1).expect("cfg");
    let (_, stale) = explore(6, &cfg);
    assert_ne!(stale, 0);
}
