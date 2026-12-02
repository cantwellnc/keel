//! Tier 1: GitHub Actions workflow semantics → typed, versioned IR.
//!
//! Planned modules:
//! - `parse`: YAML → AST with source spans (validated against GitHub's workflow schema)
//! - `expr`: `${{ }}` lexer/parser/evaluator; differential-fuzzed against `@actions/expressions`
//! - `matrix`: include/exclude expansion (pure, property-tested)
//! - `ir`: the planner's input; also consumed by `keel validate` and `keel run`
//! - `gate`: computes `keel_core::ready::StatusGate` from a job's `if:`
#![forbid(unsafe_code)]
