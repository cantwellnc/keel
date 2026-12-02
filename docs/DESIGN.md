# Keel Design Sketch

**Goal:** a CI/CD system that runs existing GitHub Actions workflows unchanged on a
backend you can host anywhere. It should be correct by construction where it matters,
boringly reliable, fast, and pleasant to use.

## 1. Shape of the system

```
          SCM webhooks / polling (GitHub, GitLab, Gitea/Forgejo, plain git)
                                │
                                ▼
 ┌──────────────────────── keel-server (N stateless replicas) ─────────────────────────┐
 │  ingest ─▶ planner ─▶ dispatcher ◀──long-poll── runners                             │
 │  (P6)      (workflow IR,   (keel-core transitions,                                  │
 │            matrix, needs)   CAS on store)                                            │
 │  reconciler/reaper (expire, unblock, concurrency)   service APIs: cache, artifacts, │
 │  UI + REST/gRPC + live log fan-out                   OIDC issuer, GITHUB_TOKEN broker│
 └──────────────┬───────────────────────────────────────────────┬──────────────────────┘
                │ CAS / txns (A2)                               │ blobs (A6)
                ▼                                               ▼
      Store: SQLite │ Postgres │ DSQL/Spanner/CRDB        Object store: FS │ S3 │ GCS │ Azure
                                                                ▲
                       keel-runner (anywhere: VM, k8s pod, laptop, Mac mini)
                       ── executes steps: run, JS actions, Docker actions,
                          composite, container jobs, service containers
```

**Deployment modes.** All modes use the same binary and differ only in config.

| Mode | Store | Blobs | Use |
|------|-------|-------|-----|
| `keel up` | embedded SQLite | local dir | laptop, homelab, single VM |
| HA | Postgres (managed on any cloud) | S3-compatible | teams |
| Planet-scale | DSQL / Spanner / CockroachDB | cloud object store | large orgs |

Server replicas hold **no durable state**, so you scale them horizontally and they need
no leader election. All coordination is CAS in the store, which keeps the trusted
surface small: if the store meets A2, Keel's safety properties hold.

## 2. Key design decisions

Each decision has an ADR in `docs/adr/`.

1. **Our own runner in Rust, wire-compatible at the *step* level, not at the runner-protocol level** ([ADR-0001](adr/0001-runner-strategy.md)).
   GitHub's runner protocol is undocumented and moves. The behaviour actions depend on is
   what we must match: env files, workflow commands, node/docker/composite execution, and
   contexts. We match it and prove the match with the conformance corpus. A shim that
   drives the official `actions/runner` is kept as a fallback option.
2. **Leases with fencing tokens for dispatch** ([ADR-0002](adr/0002-dispatch-leases-and-fencing.md)).
   Pull-based: runners long-poll, and the server leases a job with fence `f`. Safety (P1) is
   clock-free. Clocks only drive expiry (liveness). This is the same structure Brooker
   verified in his lease client.
3. **Store as the only coordinator; minimal requirements** ([ADR-0003](adr/0003-store-contract.md)).
   CAS plus serializable txns. Each backend must pass a linearizability checker under faults
   before it is supported.
4. **Logs never touch the database.** Runners stream chunks to the server. The server fans out
   live tails from memory, and sealed chunks go to the object store keyed by
   `(attempt, fence, seq)`. The DB holds only an index.
5. **Workflow IR.** YAML is parsed once into a typed, versioned IR (`keel-workflow`). The planner,
   UI, `keel validate`, and `keel run` (local) all consume the same IR, so errors are identical
   everywhere.

## 3. GitHub Actions parity checklist

| Area | Approach |
|------|----------|
| Triggers: `push`, `pull_request(_target)`, `workflow_dispatch`, `schedule`, `workflow_call`, `workflow_run`, `repository_dispatch`, `merge_group`… | SCM adapter normalizes to GitHub-shaped `github.event` payloads. For GitHub itself it is a passthrough. |
| Expressions and contexts (`github`, `env`, `vars`, `secrets`, `needs`, `matrix`, `strategy`, `steps`, `job`, `runner`, `inputs`) | `keel-workflow::expr`, differential-fuzzed against `@actions/expressions` |
| `strategy.matrix` (include/exclude, `fail-fast`, `max-parallel`) | pure expansion function, property-tested |
| `needs`, `if:`, `continue-on-error`, `timeout-minutes` | `keel-core::ready` (P4) |
| `concurrency` (+ `cancel-in-progress`) | `keel-core` concurrency module (P5) |
| Reusable workflows, composite actions, nested `uses:` | planner expands into the IR with provenance for error messages |
| JS (node20/24), Docker, and composite actions; `pre`/`post` | runner executor; action tarballs cached by `(repo, sha)` |
| `container:` and `services:` | runner via Docker/Podman API; k8s runner mode uses pods |
| `actions/cache`, `upload/download-artifact` v4 | implement the Twirp `CacheService` and `ArtifactService`, with signed URLs to our object store |
| `permissions:`, `GITHUB_TOKEN` | GitHub App installation tokens, down-scoped per job. On other SCMs, a token with equivalent scopes. |
| `id-token: write` (OIDC) | Keel is its own OIDC issuer (JWKS endpoint). Claims mirror GitHub's so cloud trust policies port over. |
| Environments, protection rules, required reviewers | stored policy plus approval gate transitions in `keel-core` |
| Secrets, vars, `::add-mask::` | envelope-encrypted (KMS or local key). Masking happens in the runner *and* again server-side (P7). |
| `runs-on: ubuntu-latest` | label routing. We publish compatible runner images; this is a known gap area (images are huge). |

**Honest limits.** Workflows that call GitHub APIs only work if the repo lives on GitHub (or
the SCM adapter emulates the endpoint). Behaviour that depends on GitHub-hosted image
contents depends on the image you run. Both are reported by `keel doctor` per workflow.

## 4. Performance targets

- Webhook → job queued: p99 < 300 ms.
- Queued → leased (idle runner available): p99 < 1 s. This uses long-poll plus `SKIP LOCKED` and avoids polling intervals.
- Live log latency: p99 < 250 ms runner→browser.
- Server overhead per job: < 5 store round-trips on the happy path.
- Constant work for the reaper: it scans expired leases by an index on `expires_at` with bounded batches, so recovery after an outage doesn't produce a thundering herd.
- Dispatch throughput is benchmarked in DST (logical time) *and* on real Postgres. Regressions fail CI.

## 5. Reliability design

- **Static stability.** Runners keep executing through a server outage and buffer logs locally (bounded). On reconnect, fenced writes either land or are cleanly rejected.
- **Bounded retries, with jitter, through a single retry budget per client.** This avoids retry storms against the store.
- **Admission control.** The queue depth per label is bounded, and the server sheds load at ingest with `503 + Retry-After` instead of degrading dispatch latency.
- **Reconciler.** Every derived fact (unblocked dependents, concurrency promotion, missed webhooks via SCM polling) is re-derivable from durable state. Crashes mid-transaction are therefore harmless (R6).
- **Upgrades.** The IR and records are versioned. The server accepts N-1 runner protocol versions, and rolling upgrades are tested in DST (mixed-version clusters).

## 6. Joyful to use

- `keel run .github/workflows/ci.yml --job test` executes locally using **the same** planner and runner as the server, with no "works locally, fails in CI" gap.
- `keel validate` gives precise, source-mapped errors, including expression type errors, before you push.
- `keel up` runs a single command and opens the UI on a localhost server with a runner attached.
- Re-run failed jobs, re-run with SSH/debug shell (`keel debug <job>` attaches to a paused job), and diff two runs' env and timings.
- The UI shows *why* a job isn't running: blocked on X, no runner with labels Y, concurrency group Z.
- Every server decision is an event. `keel explain <run>` replays the scheduler's decisions deterministically from the log.

## 7. Roadmap (each phase ends with its methodology rungs green)

0. **Spec and skeleton** *(this commit)*: SPEC, ADRs, `keel-core` state machine, and an in-Rust bounded explorer.
1. **Core verified**: Veil model of dispatch, Aeneas extraction of `keel-core`, refinement, and P1–P3 inductive invariants.
2. **Single-node vertical slice**: SQLite store, server, Linux runner, `run:` steps, `needs`, `if:`, matrix, logs, and `keel up`, with DST harness and monitor from day one.
3. **Action ecosystem**: JS, Docker, and composite actions; cache and artifact services; OIDC; expression differential fuzzing; conformance corpus ≥ 200 workflows.
4. **HA**: Postgres store with the linearizability checker, S3, multi-replica DST, and Helm chart/Terraform modules.
5. **Breadth**: other SCMs, k8s and macOS runners, environments, and approvals.
