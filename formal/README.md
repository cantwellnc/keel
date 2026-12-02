# Formal artifacts

| Dir | Tool | Rungs | Status |
|-----|------|-------|--------|
| `aeneas/` | Aeneas (Rust → Lean) | 5: no-panic, R2 fence check, `ready()`, `run_conclusion` on the *real* `keel-core` | todo |
| `veil/` | Veil (Lean) | 6: bounded model check of dispatch (N servers, M runners, CAS store, crash/pause/partition); 7: refinement to the Aeneas model; 8: inductive invariants for P1–P3 | todo |

Rules: no `sorry`, no new axioms (CI greps). Each proof and model names the spec IDs it covers.
Trusted base: Lean kernel, Aeneas, Veil, cvc5 (until replaced), and the CPU.
