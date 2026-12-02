# Rules for agents (and humans) working on Keel

Read `spec/SPEC.md` and `docs/METHODOLOGY.md` first.

1. **Spec first.** Behavioural changes start as a diff to `spec/SPEC.md` (or a new
   conformance-corpus case). Don't change Tier 0 behaviour without one.
2. **Tag coverage.** Every test, model, or proof names what it covers: `// covers: P1, R2`.
3. **`keel-core` stays pure.** It has no IO, async, clock reads, randomness, `unsafe`, or panics (prove it).
   Time is a parameter.
4. **Evidence with every Tier 0 change:** unit/property tests, `explore` test,
   `cargo mutants -p keel-core` with no new survivors, DST seeds passing, and witnesses still failing.
5. **No `sorry`, no new axioms** in `formal/`.
6. **Don't weaken a property to make a test pass.** Stop and ask a human.
7. Run `cargo test --workspace` before declaring done.
