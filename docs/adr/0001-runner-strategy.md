# ADR-0001: Own runner, step-level compatibility

**Status:** Accepted (revisit after Phase 3)

## Context
To run existing workflows, something must execute steps exactly as `actions/runner`
does. There are two options:
1. **Speak GitHub's runner protocol** so the unmodified official runner (C#) connects to Keel.
   This gives the highest fidelity for free. But the protocol is undocumented, changes without
   notice, and moves expression evaluation and job-message templating into a component we
   don't control or verify.
2. **Our own runner (Rust)** that reproduces the *observable* step semantics actions rely on:
   env files, workflow commands, node/docker/composite execution, and pre/post.

## Decision
Option 2. Fidelity is enforced by the conformance corpus (spec section 5), which records
observable behaviour from real GitHub Actions and diffs it against Keel.

## Consequences
- We own a large surface (the executor). The corpus is the mitigation and must grow with every bug report.
- One runner binary for server mode and `keel run` (local), so they never diverge.
- Option 1 stays possible as a `keel-runner-compat` shim if the corpus shows a long tail we can't close.
