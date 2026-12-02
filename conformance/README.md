# GHA conformance corpus (spec section 5)

Each case is `workflows/<name>/workflow.yml` plus `expected.json`, holding observations recorded from
a real GitHub Actions run: step outcomes and outputs, env, expression results, and job/run
conclusions. A recorder action dumps these as JSON at each step.

`cargo xtask conformance` runs each case on Keel and diffs the results against the recording,
modulo `allowlist.toml` (timestamps, IDs, hosted-image contents).

Seed the corpus from popular open-source repos' workflows, and add a case for every compatibility bug report.
