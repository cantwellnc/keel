//! Stateless control plane: ingest (P6), planner, dispatcher (long-poll leases),
//! reconciler/reaper (R3, R6), service APIs (cache, artifacts, OIDC, GITHUB_TOKEN),
//! UI/API, and live log fan-out. All IO is behind traits so `keel-sim` can run it.
#![forbid(unsafe_code)]
