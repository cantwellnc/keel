# Keel

A CI/CD system that runs your existing **GitHub Actions workflows unchanged** on a
backend you can host anywhere: a single binary with SQLite on a laptop, or stateless
replicas on Postgres and S3 in any cloud.

Built using the correctness approach from Marc Brooker's
[*A Correctness Approach for Modern Systems Software*](https://brooker.co.za/blog/2026/11/30/correctness.html):
spec first, a no-IO core, proofs on the real code, model checking, deterministic
simulation with a runtime monitor, and mutation testing, applied hardest where it matters.

| Read | For |
|------|-----|
| [`spec/SPEC.md`](spec/SPEC.md) | Properties, assumptions, protocol, and dependency semantics. The definition of "correct." |
| [`docs/DESIGN.md`](docs/DESIGN.md) | Architecture, GHA parity plan, performance and reliability, UX, roadmap |
| [`docs/METHODOLOGY.md`](docs/METHODOLOGY.md) | Verification tiers, the ladder, and the traceability matrix |
| [`docs/adr/`](docs/adr/) | Key decisions |
| [`AGENTS.md`](AGENTS.md) | Working rules for humans and coding agents |

## Layout

```
spec/            the spec (humans own this)
crates/
  keel-core      Tier 0: pure job-attempt state machine, fencing, readiness, conclusions, monitor
  keel-workflow  Tier 1: YAML → IR, expressions, matrix
  keel-store     store contract + backends (SQLite, Postgres, …)
  keel-server    stateless control plane
  keel-runner    step executor (also powers `keel run` locally)
  keel-sim       deterministic simulation (turmoil)
  keel-cli       the `keel` binary
formal/          Aeneas + Veil (Lean) proofs and models
conformance/     workflows + behaviour recorded on real GitHub Actions
```

## Status

Phase 0: spec, design, and a `keel-core` state machine with an exhaustive bounded
explorer (`cargo test -p keel-core`).
