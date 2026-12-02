"""Fail if a newly added test fn has no `covers:` tag within the 8 lines above it.

A fn counts as a test if `#[test]` is among those lines, or it is a fn inside a
`proptest!` block in a file that mentions proptest. Only fns whose name did not exist
in the file at BASE are checked.
"""
import re
import subprocess
import sys

base = sys.argv[1]


def sh(*a):
    return subprocess.run(a, capture_output=True, text=True)


files = set(sh("git", "diff", "--name-only", base).stdout.split())
files |= set(sh("git", "ls-files", "-o", "--exclude-standard").stdout.split())
fn_re = re.compile(r"^\s*(?:pub\s+)?fn\s+(\w+)")
bad = []
for f in sorted(files):
    if not f.endswith(".rs"):
        continue
    try:
        lines = open(f).read().splitlines()
    except FileNotFoundError:
        continue
    old = sh("git", "show", f"{base}:{f}")
    old_names = set(fn_re.match(l).group(1) for l in old.stdout.splitlines() if fn_re.match(l)) if old.returncode == 0 else set()
    prop = "proptest!" in "\n".join(lines)
    for i, l in enumerate(lines):
        m = fn_re.match(l)
        if not m or m.group(1) in old_names:
            continue
        window = lines[max(0, i - 8):i]
        is_test = any("#[test]" in w for w in window) or (prop and any("proptest!" in w or "#[test]" in w for w in lines[max(0, i - 40):i]) and l.startswith("    "))
        if is_test and not any("covers:" in w for w in window):
            bad.append(f"{f}:{i+1}: test `{m.group(1)}` has no `// covers:` tag")
print("\n".join(bad))
sys.exit(1 if bad else 0)
