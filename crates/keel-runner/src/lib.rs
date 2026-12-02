//! Runner: long-polls for leases, executes steps (`run`, JS, Docker, composite;
//! pre/post), implements env files and workflow commands, and masks secrets.
//! Every write carries the lease fence. Untrusted for time (A1).
//! The same executor backs `keel run` (local).
#![forbid(unsafe_code)]
