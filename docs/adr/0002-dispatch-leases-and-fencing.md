# ADR-0002: Pull-based dispatch with leases and fencing tokens

**Status:** Accepted

## Context
Runners are untrusted for time and can pause, partition, or crash (A3). Push dispatch
needs reachable runners, which conflicts with "run anywhere" (laptops, NAT). Lease-based
mutual exclusion alone is only safe under timing assumptions.

## Decision
Runners long-poll. The server leases a job attempt with a monotonically increasing
fence (P2). Every runner write carries the fence and is CAS-checked (R2), so safety (P1)
holds with **no clock assumptions**. Expiry (R3) is the only clock-driven transition, and
it affects liveness only. A late completion with a still-current fence is accepted (R4).

## Consequences
- A zombie runner can never overwrite a reassigned job's state, logs, outputs, or artifacts.
  Blob keys include the fence, so its uploads are unreachable.
- Side effects *outside* Keel (deploys, pushes) aren't fenced by us. We expose
  `KEEL_JOB_FENCE` and document passing it to fenced external stores, the same
  "enable users to build correct systems" stance as Brooker's `fenced()` API.
- Structurally identical to Brooker's lease client, so his verification recipe transfers directly.
