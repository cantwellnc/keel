#!/usr/bin/env bash
# Proof/unsafe hygiene checks (docs/METHODOLOGY.md rungs 4 and 11, CLAUDE.md rules 3 and 5).
#
#   scripts/hygiene.sh [--root <dir>]   run the checks against <dir> (default: repo root)
#   scripts/hygiene.sh --self-test      prove each check fires, using temp fixtures
#
# Checks:
#   1. no `unsafe` keyword in crates/**/*.rs or xtask/**/*.rs (comments ignored; the
#      `unsafe_code` lint name is a different word and is allowed)
#   2. unsafe_code = "forbid" in [workspace.lints.rust], and every crate opts in with
#      `[lints] workspace = true` (or keeps #![forbid(unsafe_code)] in its root file)
#   3. no `sorry` and no `axiom` in formal/**/*.lean (comments ignored)
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# strip_comments <kind> <file>: print file with comments blanked, newlines preserved.
strip_comments() {
  local kind="$1" file="$2"
  if [[ "$kind" == rust ]]; then
    perl -0777 -pe '
      s{/\*.*?\*/}{ join "", map { "\n" } $& =~ /\n/g }gse;
      s{//[^\n]*}{}g;
    ' "$file"
  else
    perl -0777 -pe '
      s{/-.*?-/}{ join "", map { "\n" } $& =~ /\n/g }gse;
      s{--[^\n]*}{}g;
    ' "$file"
  fi
}

# scan <root> <kind> <word> <dir>...: report word-boundary hits outside comments.
scan() {
  local root="$1" kind="$2" word="$3"; shift 3
  local ext=rs; [[ "$kind" == lean ]] && ext=lean
  local bad=0 d f hits line
  for d in "$@"; do
    [[ -d "$root/$d" ]] || continue
    while IFS= read -r -d '' f; do
      hits="$(strip_comments "$kind" "$f" | grep -nw -- "$word" || true)"
      if [[ -n "$hits" ]]; then
        while IFS= read -r line; do echo "  ${f#"$root"/}:$line"; done <<<"$hits"
        bad=1
      fi
    done < <(find "$root/$d" -type f -name "*.$ext" -print0 | sort -z)
  done
  return $bad
}

check_unsafe_keyword() {
  local out; out="$(scan "$1" rust unsafe crates xtask)" && return 0
  echo "FAIL: 'unsafe' keyword found:"; echo "$out"; return 1
}

check_lints() {
  local root="$1" bad=0 manifest dir
  if ! awk '/^\[/{s=($0=="[workspace.lints.rust]")} s && /^unsafe_code[[:space:]]*=[[:space:]]*"forbid"/{f=1} END{exit !f}' "$root/Cargo.toml" 2>/dev/null; then
    echo "FAIL: Cargo.toml lacks [workspace.lints.rust] unsafe_code = \"forbid\""; bad=1
  fi
  for manifest in "$root"/crates/*/Cargo.toml "$root"/xtask/Cargo.toml; do
    [[ -f "$manifest" ]] || continue
    dir="$(dirname "$manifest")"
    if awk '/^\[/{s=($0=="[lints]")} s && /^workspace[[:space:]]*=[[:space:]]*true/{f=1} END{exit !f}' "$manifest"; then
      continue
    fi
    if grep -qs 'forbid(unsafe_code)' "$dir"/src/lib.rs "$dir"/src/main.rs; then continue; fi
    echo "FAIL: ${manifest#"$root"/} has neither '[lints] workspace = true' nor #![forbid(unsafe_code)]"
    bad=1
  done
  return $bad
}

check_proofs() {
  local root="$1" bad=0 out word
  for word in sorry axiom; do
    if ! out="$(scan "$root" lean "$word" formal)"; then
      echo "FAIL: '$word' found in formal/:"; echo "$out"; bad=1
    fi
  done
  return $bad
}

run_checks() {
  local root="$1" rc=0
  check_unsafe_keyword "$root" || rc=1
  check_lints "$root" || rc=1
  check_proofs "$root" || rc=1
  [[ $rc -eq 0 ]] && echo "hygiene: OK"
  return $rc
}

case "${1:-}" in
  --self-test) exec "$SCRIPT_DIR/tests/hygiene_selftest.sh" ;;
  --root) run_checks "$(cd "${2:?--root needs a dir}" && pwd)"; exit $? ;;
  "") run_checks "$(cd "$SCRIPT_DIR/.." && pwd)"; exit $? ;;
  *) echo "usage: $0 [--root <dir> | --self-test]" >&2; exit 2 ;;
esac
