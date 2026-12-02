#!/usr/bin/env bash
# Non-vacuity test for scripts/hygiene.sh (methodology rung 11): builds temp fixture
# trees (never touching the real repo) and asserts each check fires on bad input
# and stays quiet on clean input.
set -uo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HYGIENE="$SCRIPT_DIR/../hygiene.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
FAILS=0

# mkfix <name>: create a clean baseline fixture, print its path
mkfix() {
  local d="$TMP/$1"
  mkdir -p "$d/crates/foo/src" "$d/formal/Keel"
  cat >"$d/Cargo.toml" <<'T'
[workspace]
members = ["crates/*"]
[workspace.lints.rust]
unsafe_code = "forbid"
T
  printf '[package]\nname = "foo"\n[lints]\nworkspace = true\n' >"$d/crates/foo/Cargo.toml"
  cat >"$d/crates/foo/src/lib.rs" <<'T'
#![forbid(unsafe_code)]
// an unsafe comment is fine
/* so is unsafe { } in a block comment */
pub fn f() {}
T
  cat >"$d/formal/Keel/Ok.lean" <<'T'
-- sorry in a comment is fine; so is axiom
/- block: sorry axiom -/
theorem t : True := trivial
T
  echo "$d"
}

expect() { # expect pass|fail <fixture-dir> <label>
  "$HYGIENE" --root "$2" >"$TMP/out" 2>&1; local rc=$?
  if [[ "$1" == pass && $rc -eq 0 ]] || [[ "$1" == fail && $rc -ne 0 ]]; then
    echo "ok   $3"
  else
    echo "BAD  $3 (expected $1, exit $rc)"; sed 's/^/     /' "$TMP/out"; FAILS=$((FAILS+1))
  fi
}

d="$(mkfix clean)"
expect pass "$d" "clean fixture passes"

d="$(mkfix no-formal)"; rm -rf "$d/formal"
expect pass "$d" "no formal/ dir passes"

d="$(mkfix unsafe)"; echo 'pub fn g() { unsafe { } }' >>"$d/crates/foo/src/lib.rs"
expect fail "$d" "unsafe block fails"

d="$(mkfix unsafe-xtask)"; mkdir -p "$d/xtask/src"; echo 'unsafe fn h() {}' >"$d/xtask/src/main.rs"
expect fail "$d" "unsafe in xtask fails"

d="$(mkfix sorry)"; echo 'theorem u : False := by sorry' >"$d/formal/Keel/Bad.lean"
expect fail "$d" "sorry fails"

d="$(mkfix axiom)"; echo 'axiom foo : False' >"$d/formal/Keel/Bad.lean"
expect fail "$d" "axiom fails"

d="$(mkfix nolints)"
printf '[package]\nname = "foo"\n' >"$d/crates/foo/Cargo.toml"
echo 'pub fn z() {}' >"$d/crates/foo/src/lib.rs"
expect fail "$d" "crate without workspace lints or forbid fails"

d="$(mkfix noforbid)"
printf '[workspace]\n[workspace.lints.rust]\nunsafe_code = "warn"\n' >"$d/Cargo.toml"
expect fail "$d" "workspace lint not forbid fails"

if [[ $FAILS -eq 0 ]]; then echo "self-test: all checks proven non-vacuous"; exit 0; fi
echo "self-test: $FAILS failure(s)"; exit 1
