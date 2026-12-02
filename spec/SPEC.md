# Keel Specification

> This document is the anchor. "Correct" means "matches this spec." Code, models,
> proofs, simulations, and tests all trace back to the numbered items here.
> Change the spec first, then everything downstream.

The spec has four parts, following Brooker's structure:

1. **Properties** (P*, L*): what must always or eventually hold.
2. **Assumptions** (A*): what we rely on, and which properties depend on which assumptions.
3. **Protocol**: a structured description of the dispatch protocol.
4. **Dependency semantics**: what we require of the store, object store, SCM, and runners.

Compatibility with GitHub Actions is specified separately (section 5). It is
defined observationally, by a conformance corpus, not by prose.

---

## 1. Properties

### Safety (proved or exhaustively checked; see the `docs/METHODOLOGY.md` matrix)

| ID | Property | Depends on |
|----|----------|------------|
| **P1** | **Fenced single-writer.** For each job attempt, the store accepts a state-changing write (start, step result, log seal, output, completion) only if it carries the attempt's *current* fence. There is at most one current fence at any time. | A2 |
| **P2** | **Fence monotonicity.** The fences issued for a job attempt strictly increase. A fence is never reused. | A2 |
| **P3** | **Terminal stability.** Once a job attempt reaches `Done(c)`, its state and conclusion `c` never change. A re-run creates a *new* attempt and never mutates an old one. | A2 |
| **P4** | **Dependency order.** A job never enters `Queued` until every job in `needs` is `Done` and its `if:` has been evaluated against those conclusions. | A2 |
| **P5** | **Concurrency groups.** For each `concurrency.group`, at most one run or job is `Running` and at most one is `Pending`, with GHA's replacement and `cancel-in-progress` semantics. | A2 |
| **P6** | **Event idempotence.** Ingesting the same SCM delivery (by delivery ID) any number of times creates exactly one set of runs. | A2, A4 |
| **P7** | **Secret confinement.** A secret value is delivered only to job attempts whose workflow is entitled to it (repo/env/org scope, fork rules), and is masked in every log line the server stores. | — |
| **P8** | **Conclusion function.** A run's conclusion is a pure function of its jobs' terminal conclusions and matches GHA's rules (see `keel-core::conclusion`). | — |

Safety properties **must not** depend on clocks. Time appears only in liveness.

### Liveness (model-checked and simulated; not proved)

| ID | Property | Depends on |
|----|----------|------------|
| **L1** | A `Queued` job whose labels match a connected, idle runner is leased within `dispatch_slo` (target p99 < 1 s). | A1, A3 |
| **L2** | A job whose runner crashes or partitions returns to `Queued`, or fails with `runner_lost` after `max_reassign`, within `lease_ttl·(1+ρ) + reap_interval`. | A1 |
| **L3** | Every run eventually reaches a terminal state (bounded by `timeout-minutes` and the default 360 min job timeout). | A1 |
| **L4** | No spurious loss: a healthy runner that heartbeats on schedule never loses its lease. | A1, A5 |

## 2. Assumptions

| ID | Assumption |
|----|------------|
| **A1** | Each server node's monotonic clock runs within `[1-ρ, 1+ρ]` of real time. Runners' clocks are **not** trusted for anything. |
| **A2** | The store provides strictly serializable compare-and-swap on a single record and serializable multi-record transactions (see section 4). |
| **A3** | Runners may crash, pause (GC, VM migration, laptop lid) or partition for arbitrary durations, and may come back and act on stale state. Fencing exists because of this. |
| **A4** | SCM webhooks are delivered at least once, possibly duplicated, possibly reordered, possibly never (a periodic reconciler covers the last case). |
| **A5** | Runner→server heartbeat latency is below `lease_ttl / 3` in the healthy case. |
| **A6** | The object store gives read-after-write consistency for new keys (S3, GCS, Azure Blob, MinIO, and local FS all do). |
| **A7** | Job attempt records are never deleted while any runner could still present their fence. Retention GC waits at least `max_lease_ttl` after `Done`. |

## 3. Dispatch protocol (structured description)

State machine for a **job attempt**. It is implemented as a pure function in
`crates/keel-core` and modelled in `formal/veil`.

```
           deps satisfied            lease(runner)                start(fence)
 Blocked ───────────────▶ Queued ─────────────────▶ Leased{f} ───────────────▶ Running{f}
    │                      ▲  ▲                         │                          │
    │ deps failed /        │  └──── expire (now ≥ exp) ─┘                          │
    │ if:false             └─────── expire (now ≥ exp, reassign < max) ────────────┤
    ▼                                                                              │ complete(f, c)
 Done{skipped}   ◀── cancel (any non-Done state) ──▶ Done{cancelled}               ▼
                                                     Done{failure/runner_lost} ◀── Done{c}
```

Rules:

- **R1.** `lease` assigns fence `f = next_fence; next_fence += 1` (P2).
- **R2.** `start`, `heartbeat`, `complete`, and every runner write carry `f`. They are rejected with `StaleFence` unless `f` equals the current fence (P1). This check uses no clock.
- **R3.** `expire` is the *only* clock-driven transition. It is executed by any server node (they're all stateless), and it is CAS-guarded on the record version.
- **R4.** A completion that arrives after the lease deadline but **before** an expire has been committed is **accepted**, because its fence is still current. This keeps L4 cheap without weakening P1.
- **R5.** Cancellation is a state transition, not a signal. The runner learns about it on its next heartbeat (≤ `lease_ttl/3`) and the server stops accepting its writes immediately.
- **R6.** All transitions are a single CAS on `(job_attempt_id, version)`. Cross-record effects (unblocking dependents, concurrency-group promotion) happen in the same transaction, or via an idempotent follow-up reconciler that re-derives them from durable state.

## 4. Dependency semantics

**Store** (`keel-store`). It is required to provide:
- single-record CAS on `version` with strict serializability;
- serializable multi-record transactions for R6;
- `SKIP LOCKED`-style or equivalent non-blocking queue scan (performance, not correctness).

Implementations: SQLite (single node, embedded), Postgres (default HA), and later
CockroachDB, Aurora DSQL, Spanner, FoundationDB. An implementation is *conformant*
only if it passes `keel-store`'s linearizability checker (Porcupine-style history
checking under fault injection).

**Object store**: logs, artifacts, caches. It must satisfy A6. Content is addressed by
`(attempt, fence, chunk)` so that a stale runner's uploads are unreachable,
not merely rejected.

**Runner**: untrusted for time and for correctness. It is trusted to run the job it
was given, with only the secrets it was given.

## 5. GitHub Actions compatibility

Compatibility is defined by `conformance/`. That corpus holds workflows plus the
**observed behaviour on real GitHub Actions** (step outcomes, outputs, env,
expression results, run and job conclusions, log markers), captured by a recorder
workflow. Keel is compatible with workflow W iff its observations on W match the
recorded ones, modulo a documented allowlist (timestamps, IDs, hosted-image
differences).

Sub-oracles:
- **Expressions**: differential fuzzing against `@actions/expressions` (GitHub's own TS evaluator).
- **Workflow schema**: GitHub's published workflow JSON schema + `actions/languageservices` parser.
- **Runner semantics** (`$GITHUB_OUTPUT`, `$GITHUB_ENV`, `$GITHUB_PATH`, `$GITHUB_STEP_SUMMARY`, `::add-mask::`, `::group::`, post steps, composite actions, container jobs, service containers): the recorded corpus.
- **Service APIs** used by first-party actions (cache v2 Twirp, artifacts v4 Twirp + blob, OIDC token, `GITHUB_TOKEN`): contract tests replayed against recorded request/response pairs.
