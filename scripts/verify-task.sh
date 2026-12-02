#!/usr/bin/env bash
# Acceptance harness for agent-delivered work (see CLAUDE.md / docs/METHODOLOGY.md).
#
#   scripts/verify-task.sh --base <rev> --allow '<glob>' [--allow ...] \
#                          [--mutants] [--check '<shell cmd>' ...]
#
# Compares the working tree (committed + uncommitted + untracked) against <rev> and
# runs every gate. Prints a table; exits non-zero if any gate fails.
# Globs use bash `==` matching, so `*` also matches `/`.
set -uo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT" || exit 2
BASE=""; ALLOW=(); CHECKS=(); MUTANTS=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --allow) ALLOW+=("$2"); shift 2 ;;
    --check) CHECKS+=("$2"); shift 2 ;;
    --mutants) MUTANTS=1; shift ;;
    *) echo "unknown arg $1" >&2; exit 2 ;;
  esac
done
[[ -n "$BASE" ]] || { echo "--base required" >&2; exit 2; }

# Paths no agent may touch: humans own the spec/methodology/ADRs; the harness is mine.
FORBIDDEN=(spec/* CLAUDE.md AGENTS.md docs/METHODOLOGY.md docs/adr/* scripts/verify-task.sh scripts/harness/*)

RESULTS=(); FAILED=0
LOG_DIR="${TMPDIR:-/tmp}/keel-verify.$$"; mkdir -p "$LOG_DIR"
gate() { # gate <name> <command...>
  local name="$1"; shift
  local file="${name//[^A-Za-z0-9_.-]/_}"   # sanitize: names may contain / or spaces
  if "$@" >"$LOG_DIR/$file.log" 2>&1; then RESULTS+=("PASS  $name")
  else RESULTS+=("FAIL  $name   (log: $LOG_DIR/$file.log)"); FAILED=1; fi
}

changed_files() {
  { git diff --name-only "$BASE"; git ls-files -o --exclude-standard; } | sort -u
}

g_scope() {
  local bad=0 f p ok
  while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    for p in "${FORBIDDEN[@]}"; do
      if [[ "$f" == $p ]]; then echo "forbidden path touched: $f"; bad=1; fi
    done
    ok=0
    for p in "${ALLOW[@]}"; do [[ "$f" == $p ]] && ok=1; done
    [[ $ok -eq 1 ]] || { echo "out of scope: $f"; bad=1; }
  done < <(changed_files)
  return $bad
}

g_fmt()    { cargo fmt --check; }
g_clippy() { cargo clippy --workspace --all-targets -- -D warnings; }
g_tests()  { cargo test --workspace; }

# Properties are not weakened: no net loss of #[test] fns or assert lines, no new
# ignore/allow/unsafe/todo in .rs files that existed at BASE.
g_weaken() {
  local bad=0 f
  while IFS= read -r f; do
    [[ "$f" == *.rs ]] || continue
    git cat-file -e "$BASE:$f" 2>/dev/null || continue   # new file: nothing to weaken
    [[ -f "$f" ]] || { echo "deleted existing source file: $f"; bad=1; continue; }
    local d; d="$(git diff "$BASE" -- "$f")"
    local rt at ra aa
    rt=$(grep -cE '^-\s*#\[test\]' <<<"$d"); at=$(grep -cE '^\+\s*#\[test\]' <<<"$d")
    ra=$(grep -cE '^-\s*(debug_)?assert' <<<"$d"); aa=$(grep -cE '^\+\s*(debug_)?assert' <<<"$d")
    (( rt > at )) && { echo "$f: net loss of #[test] ($rt removed, $at added)"; bad=1; }
    (( ra > aa )) && { echo "$f: net loss of assertions ($ra removed, $aa added)"; bad=1; }
    if grep -nE '^\+.*(#\[ignore|#!?\[allow\(|unsafe|todo!|unimplemented!)' <<<"$d"; then
      echo "$f: added ignore/allow/unsafe/todo"; bad=1; fi
  done < <(changed_files)
  return $bad
}

# New test fns must carry a `// covers:` tag (CLAUDE.md rule 2).
g_covers() { python3 -I scripts/harness/check_covers.py "$BASE"; }

# keel-core purity (CLAUDE.md rule 3), checked textually outside #[cfg(test)].
g_purity() {
  local bad=0 f
  local pat='std::time|Instant|SystemTime|std::fs|std::io|std::net|std::thread|std::env|rand::|\basync\b|\.await|\bunsafe\b|\.unwrap\(\)|\.expect\(|panic!|unreachable!|todo!|unimplemented!'
  for f in crates/keel-core/src/*.rs; do
    local body; body="$(awk '/#\[cfg\(test\)\]/{exit} {print}' "$f" | grep -vE '^\s*//')"
    if grep -nE "$pat" <<<"$body"; then echo "impure construct in $f"; bad=1; fi
  done
  # no runtime dependencies at all
  if awk '/^\[dependencies\]/{d=1;next} /^\[/{d=0} d && NF' crates/keel-core/Cargo.toml | grep -q .; then
    echo "keel-core has runtime dependencies"; bad=1; fi
  return $bad
}

# Witnesses and the explorer must still exist and pass.
g_witness() {
  grep -q 'fn witness_stale_completion_is_reachable' crates/keel-core/tests/explore.rs &&
  grep -q 'fn bounded_explore_two_runners' crates/keel-core/tests/explore.rs &&
  cargo test -p keel-core --test explore
}

# Proof hygiene: no sorry / axiom in formal/.
g_formal() { ! grep -rnE '\b(sorry|axiom)\b' formal/ --include='*.lean' 2>/dev/null; }

g_mutants() { cargo mutants -p keel-core --no-shuffle; }

gate scope   g_scope
gate fmt     g_fmt
gate clippy  g_clippy
gate tests   g_tests
gate weaken  g_weaken
gate covers  g_covers
gate purity  g_purity
gate witness g_witness
gate formal  g_formal
[[ $MUTANTS -eq 1 ]] && gate mutants g_mutants
for c in "${CHECKS[@]:-}"; do
  [[ -n "$c" ]] && gate "check:$c" bash -c "$c"
done

printf '%s\n' "${RESULTS[@]}"
if [[ $FAILED -ne 0 ]]; then
  for r in "${RESULTS[@]}"; do
    [[ "$r" == FAIL* ]] || continue
    n="$(sed -E 's/^FAIL  (.*)   \(log: .*/\1/' <<<"$r")"; f="${n//[^A-Za-z0-9_.-]/_}"; echo "--- $n ---"; tail -15 "$LOG_DIR/$f.log"
  done
  echo "VERIFY: FAIL"; exit 1
fi
echo "VERIFY: PASS"
