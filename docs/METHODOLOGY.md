# Methodology

Keel follows the correctness approach in Marc Brooker's
[*A Correctness Approach for Modern Systems Software*](https://brooker.co.za/blog/2026/11/30/correctness.html):
everything grows from a spec, a no-IO core is verified by layered and mutually
reinforcing techniques, and AI agents do most of the mechanical work while humans
own the properties and assumptions.

Brooker is explicit that this bar is for **systems software** and not for most
business logic. So Keel applies it in **tiers**.

## Tiers

| Tier | What | Bar |
|------|------|-----|
| **0: Protocol core** | `keel-core`: job-attempt state machine, fencing, DAG readiness, concurrency groups, conclusion function | Full ladder (below) |
| **1: Semantics** | `keel-workflow`: YAML → IR, expressions, matrix expansion, `if:` evaluation, contexts; `keel-store` conformance | Property tests, differential fuzzing against GitHub's own implementations, conformance corpus, mutation testing |
| **2: Glue** | HTTP/gRPC APIs, UI, CLI, SCM adapters, runner executor plumbing | Unit + integration + DST coverage as a side effect of Tier 0 sims |

## The ladder (Tier 0)

Each rung lists what it buys us, the tool used, and where it lives. These steps mirror the post.

1. **Spec**: [`spec/SPEC.md`](../spec/SPEC.md). Properties P1–P8 and L1–L4, assumptions A1–A7, the protocol, and dependency semantics. Every test, proof, and model names the IDs it covers.
2. **Misuse-resistant API**: fenced writes are the *only* way a runner can mutate state, and the type system makes an unfenced write unrepresentable. `Config` validates `lease_ttl`, `max_reassign`, `ρ`, and the rest, and rejects illegal combinations at startup. Goal: let *operators and action authors* build correct pipelines, not just make Keel correct.
3. **No-IO core**: `keel-core` has no async, no IO, no clock reads, and no randomness. Time is an input. This is what makes rungs 5–9 possible.
4. **Safe Rust only**: `unsafe_code = "forbid"` at the workspace level. CI fails on any `unsafe` in runtime crates.
5. **Proofs on the real code (Aeneas → Lean)**: `formal/aeneas`. Extract `keel-core` and prove (a) no panics, (b) the fence check in `transition` implements R2 exactly, (c) `ready()` implements P4, (d) `run_conclusion` implements P8.
6. **Bounded model checking (Veil)**: `formal/veil`. Protocol model with N servers, M runners, and a CAS store, with crash, pause, and partition. Small instances, exhaustive BFS. A cheap in-Rust version runs in `cargo test` (`keel-core/tests/explore.rs`) to give fast feedback.
7. **Refinement**: a Lean proof that the Aeneas-extracted model refines the Veil model, so rung 6 says something about the code and not just about a sketch.
8. **Inductive invariants**: P1–P3 for all instance sizes. The SMT solver (cvc5) is in the trusted computing base for now; replace it with Lean proofs as agent time allows.
9. **Deterministic simulation testing**: `keel-sim` uses `turmoil`. It runs the *real* server, runner, and store-driver code against a simulated store with configurable linearizable semantics. It injects partitions, crashes, pauses, clock drift within ρ, and duplicate or reordered webhooks. A seed reproduces a failure exactly.
   - **Forced rare transitions.** The sim tracks coverage of a named list of rare transitions and fails if any is never hit. The list: `complete_after_deadline_before_expire`, `stale_runner_writes_after_reassign`, `cancel_races_complete`, `expire_races_heartbeat`, `duplicate_delivery`, `rerun_while_old_attempt_running`, `concurrency_replace_pending`, `server_crash_mid_txn`, `max_reassign_exhausted`, and others.
10. **Runtime monitor in sim**: every committed transition in every sim run is checked against the model's transition relation. Initially this is the Rust `keel_core::monitor`, later the Lean-exported checker, in the spirit of PObserve. The sim fails on any transition the model doesn't allow, even if no assertion fired.
11. **Mutation testing and non-vacuity**:
    - `cargo mutants` on `keel-core` and `keel-workflow`. Surviving mutants are bugs in the test suite.
    - Proof hygiene: no `sorry`, no new axioms (CI greps), and a deliberately false lemma must fail.
    - **Witness runs**: for each property we also assert a *false-by-design* variant. Example: "no completion is ever rejected." The checker must find a counterexample. If it doesn't, the checker is vacuous.
12. **Unit and property tests**: fast regressions. Property tests for the codec round-trip, strict rejection of malformed stored records, and DAG/matrix invariants.
13. **Integration**: real Postgres, real SQLite, real S3/MinIO, and a real GitHub App against a sandbox org. Run on every merge to `main`.

## How we work with agents

- **Humans own** `spec/`, the property and assumption tables, the rare-transition list, and ADRs. **Agents own** most implementation, proofs, models, and test scaffolding.
- A change starts as a spec diff (`spec/SPEC.md`) or a conformance-corpus addition, never as code.
- Reviews focus on *the spec diff and the evidence*: which rungs cover the new or changed IDs, whether mutation scores held, and whether witnesses still fail. Line-by-line review of Tier 0 implementation code is optional; review of spec changes is not.
- `AGENTS.md` encodes this so every agent session starts from the same rules.

## Traceability

`docs/traceability.md` is generated by `cargo xtask trace`. It scans `// covers: P1, R2`
tags in tests, proofs, and models, and fails CI if any spec ID has no coverage at
the rung the matrix below requires.

| ID | Proof (Aeneas/Lean) | Model check (Veil) | Inductive | DST + monitor | Property/unit |
|----|----|----|----|----|----|
| P1 | ● R2 fence check | ● | ● | ● | ● |
| P2 | ● | ● | ● | ● | ● |
| P3 | ● | ● | ● | ● | ● |
| P4 | ● `ready()` | ● | ○ | ● | ● |
| P5 | ○ | ● | ○ | ● | ● |
| P6 | – | ● | – | ● | ● |
| P7 | – | – | – | ● (masking oracle) | ● |
| P8 | ● | – | – | ● | ● |
| L1–L4 | – | ● (bounded) | – | ● | – |

● required · ○ stretch goal · – not applicable
