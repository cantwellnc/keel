# ADR-0003: The store is the only coordinator

**Status:** Accepted

## Decision
Servers are stateless. All coordination is CAS plus serializable transactions in a
pluggable store (spec section 4). There is no leader election, no gossip, and no
in-memory authoritative state.

## Consequences
- Easy deploys: any cloud's managed Postgres works, and SQLite works for single node.
- Each store backend must pass the linearizability checker under fault injection before
  it is marked supported. The trusted computing base is "the store meets A2."
- Throughput ceiling = store CAS throughput. Use `SKIP LOCKED` batching and keep hot rows
  small. Logs and blobs never go in the DB.
