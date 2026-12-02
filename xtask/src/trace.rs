//! Tag scanning, rung classification, report rendering and check logic.
//! Everything here is pure (strings in, strings out) so it can be tested on fixtures.

use crate::matrix::{self, id_key, Req, Rung};
use std::collections::{BTreeMap, BTreeSet};

/// Path -> rung table (first matching prefix wins). Files matching nothing here are
/// classified by [`classify`]'s fallback: unit/property if the file contains tests,
/// otherwise an implementation annotation.
pub const RUNG_TABLE: &[(&str, Rung)] = &[
    ("formal/aeneas/", Rung::Proof),
    ("formal/veil/", Rung::Model),
    ("crates/keel-core/tests/explore.rs", Rung::ModelBounded),
    ("crates/keel-sim/", Rung::Dst),
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tag {
    pub id: String,
    pub rung: Rung,
    pub path: String,
    pub line: usize,
}

/// Is `s` shaped like a spec ID (P/L/A/R followed by digits)?
fn is_id(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('P' | 'L' | 'A' | 'R'))
        && c.clone().next().is_some()
        && c.all(|ch| ch.is_ascii_digit())
}

/// Spec IDs from SPEC.md: table rows `| **P1** |` and rule bullets `- **R1.**`.
pub fn parse_spec_ids(spec: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in spec.lines() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix("| **").or_else(|| t.strip_prefix("- **")) else {
            continue;
        };
        let Some((id, _)) = rest.split_once("**") else {
            continue;
        };
        let id = id.trim_end_matches('.');
        if is_id(id) {
            out.insert(id.to_string());
        }
    }
    out
}

/// IDs named by a tag line, or `None` if the line is not a tag.
fn tag_ids(line: &str) -> Option<Vec<String>> {
    let t = line.trim_start();
    let rest = t
        .strip_prefix("// covers:")
        .or_else(|| t.strip_prefix("-- covers:"))?;
    Some(
        rest.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| is_id(w))
            .map(str::to_string)
            .collect(),
    )
}

pub fn classify(path: &str, text: &str) -> Rung {
    for (prefix, rung) in RUNG_TABLE {
        if path.starts_with(prefix) {
            return *rung;
        }
    }
    let has_tests =
        path.contains("/tests/") || text.contains("#[test]") || text.contains("proptest!");
    if path.ends_with(".rs") && has_tests {
        Rung::Unit
    } else {
        Rung::Impl
    }
}

pub fn scan_text(path: &str, text: &str) -> Vec<Tag> {
    let rung = classify(path, text);
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(ids) = tag_ids(line) {
            for id in ids {
                out.push(Tag {
                    id,
                    rung,
                    path: path.to_string(),
                    line: i + 1,
                });
            }
        }
    }
    out
}

type Index<'a> = BTreeMap<(&'a str, Rung), Vec<&'a Tag>>;

fn index(tags: &[Tag]) -> Index<'_> {
    let mut m: Index = BTreeMap::new();
    for t in tags {
        m.entry((t.id.as_str(), t.rung)).or_default().push(t);
    }
    for v in m.values_mut() {
        v.sort();
    }
    m
}

fn count(idx: &Index, id: &str, rung: Rung) -> usize {
    idx.get(&(id, rung)).map_or(0, Vec::len)
}

/// Errors for `--check` (a) and (b). Staleness (c) is checked by the caller.
pub fn check(spec_ids: &BTreeSet<String>, tags: &[Tag]) -> Vec<String> {
    let mut errs = Vec::new();
    let mut sorted: Vec<&Tag> = tags.iter().collect();
    sorted.sort();
    for t in sorted {
        if !spec_ids.contains(&t.id) {
            errs.push(format!(
                "{}:{}: tag names unknown spec ID {}",
                t.path, t.line, t.id
            ));
        }
    }
    let idx = index(tags);
    for (id, rung) in matrix::ACTIVE {
        if !spec_ids.contains(*id) {
            errs.push(format!("ACTIVE requirement names unknown spec ID {id}"));
        } else if count(&idx, id, *rung) == 0 {
            errs.push(format!("uncovered: {id} has no {} coverage", rung.label()));
        }
    }
    errs
}

fn status(req: Req, active: bool, n: usize) -> String {
    if n > 0 {
        return format!("covered ({n})");
    }
    if active {
        return "**UNCOVERED**".into();
    }
    match req {
        Req::Required => "planned".into(),
        Req::Stretch => "stretch".into(),
        Req::NotApplicable => "–".into(),
    }
}

fn locations(idx: &Index, id: &str, rung: Rung) -> String {
    match idx.get(&(id, rung)) {
        Some(v) => v
            .iter()
            .map(|t| format!("`{}:{}`", t.path, t.line))
            .collect::<Vec<_>>()
            .join(", "),
        None => String::new(),
    }
}

/// Render `docs/traceability.md`. Deterministic: sorted, no timestamps.
pub fn render(spec_ids: &BTreeSet<String>, tags: &[Tag]) -> String {
    let idx = index(tags);
    let mut ids: Vec<&String> = spec_ids.iter().collect();
    ids.sort_by_key(|i| id_key(i));
    let mut o = String::new();
    o.push_str("# Traceability\n\n");
    o.push_str("<!-- Generated by `cargo xtask trace`. Do not edit; CI fails if stale. -->\n\n");
    o.push_str("Coverage is read from `// covers:` tags (`-- covers:` in Lean). Rung is classified by path\n");
    o.push_str(
        "(see `RUNG_TABLE` in `xtask/src/trace.rs`). Required rungs come from the matrix in\n",
    );
    o.push_str("`docs/METHODOLOGY.md`; only rungs listed in `ACTIVE` (`xtask/src/matrix.rs`) are enforced.\n");
    o.push_str(
        "A tag on a non-test item in a file that also contains tests counts as unit/property\n",
    );
    o.push_str("coverage; a tag in a file with no tests is an implementation annotation only.\n\n");
    o.push_str(
        "Status: `covered (n)` has n tags; `UNCOVERED` is an enforced gap; `planned` is required\n",
    );
    o.push_str("by the matrix but not yet enforced; `stretch` is a stretch goal; `–` is not applicable.\n\n");

    let summary_rungs = [
        Rung::Proof,
        Rung::Model,
        Rung::ModelBounded,
        Rung::Inductive,
        Rung::Dst,
        Rung::Unit,
    ];
    let groups: [(&str, char); 4] = [
        ("Safety properties (P)", 'P'),
        ("Liveness properties (L)", 'L'),
        ("Protocol rules (R)", 'R'),
        ("Assumptions (A, not enforced)", 'A'),
    ];
    o.push_str("## Summary\n\n");
    o.push_str(
        "| ID | proof | model | model (bounded stand-in) | inductive | dst | unit/property |\n",
    );
    o.push_str("|----|----|----|----|----|----|----|\n");
    for id in &ids {
        o.push_str(&format!("| {id} |"));
        for r in summary_rungs {
            let (req, active) = if r == Rung::ModelBounded {
                let req = matrix::requirement(id, Rung::Model);
                let req = if req == Req::Required {
                    Req::Required
                } else {
                    Req::NotApplicable
                };
                (req, matrix::is_active(id, r))
            } else {
                (matrix::requirement(id, r), matrix::is_active(id, r))
            };
            let req = if r == Rung::ModelBounded && !active {
                Req::NotApplicable
            } else {
                req
            };
            o.push_str(&format!(" {} |", status(req, active, count(&idx, id, r))));
        }
        o.push('\n');
    }
    o.push('\n');

    for (title, fam) in groups {
        let group: Vec<&&String> = ids.iter().filter(|i| i.starts_with(fam)).collect();
        if group.is_empty() {
            continue;
        }
        o.push_str(&format!("## {title}\n\n"));
        for id in group {
            o.push_str(&format!(
                "### {id}\n\n| Rung | Status | Locations |\n|----|----|----|\n"
            ));
            let all = [
                Rung::Proof,
                Rung::Model,
                Rung::ModelBounded,
                Rung::Inductive,
                Rung::Dst,
                Rung::Unit,
                Rung::Impl,
            ];
            let mut rows = 0;
            for r in all {
                let n = count(&idx, id, r);
                let mreq = if r == Rung::ModelBounded {
                    Req::NotApplicable
                } else {
                    matrix::requirement(id, r)
                };
                let active = matrix::is_active(id, r);
                if n == 0 && mreq == Req::NotApplicable && !active {
                    continue;
                }
                let st = if r == Rung::Impl {
                    format!("({n})")
                } else {
                    status(mreq, active, n)
                };
                o.push_str(&format!(
                    "| {} | {} | {} |\n",
                    r.label(),
                    st,
                    locations(&idx, id, r)
                ));
                rows += 1;
            }
            if rows == 0 {
                o.push_str("| – | no coverage required or present | |\n");
            }
            o.push('\n');
        }
    }
    while o.ends_with("\n\n") {
        o.pop();
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "| **P1** | **Fenced** |\n| **L2** | x |\n| **A2** | y |\n- **R2.** `start`\n| ID | Property |\n| **P8** | z |\n";

    fn ids() -> BTreeSet<String> {
        parse_spec_ids(SPEC)
    }

    fn tag(id: &str, rung: Rung) -> Tag {
        Tag {
            id: id.into(),
            rung,
            path: "f.rs".into(),
            line: 1,
        }
    }

    // covers: (tooling)
    #[test]
    fn parses_spec_ids_from_tables_and_rules() {
        let got: Vec<String> = ids().into_iter().collect();
        assert_eq!(got, ["A2", "L2", "P1", "P8", "R2"]);
    }

    // covers: (tooling)
    #[test]
    fn parses_tags_with_parentheticals_and_lean_style() {
        let src = "x\n    // covers: L2 (bounded), R3\n-- covers: P1,A2\n// covers: (tooling)\n// not covers: P1\n";
        let tags = scan_text("crates/a/src/x.rs", src);
        let got: Vec<(&str, usize)> = tags.iter().map(|t| (t.id.as_str(), t.line)).collect();
        assert_eq!(got, [("L2", 2), ("R3", 2), ("P1", 3), ("A2", 3)]);
    }

    // covers: (tooling)
    #[test]
    fn classifies_by_path_and_content() {
        assert_eq!(classify("formal/aeneas/A.lean", ""), Rung::Proof);
        assert_eq!(classify("formal/veil/M.lean", ""), Rung::Model);
        assert_eq!(
            classify("crates/keel-core/tests/explore.rs", ""),
            Rung::ModelBounded
        );
        assert_eq!(classify("crates/keel-sim/src/lib.rs", ""), Rung::Dst);
        assert_eq!(classify("crates/keel-core/tests/other.rs", ""), Rung::Unit);
        assert_eq!(
            classify("crates/keel-core/src/a.rs", "#[test]\nfn t(){}"),
            Rung::Unit
        );
        assert_eq!(
            classify("crates/keel-core/src/a.rs", "fn f(){}"),
            Rung::Impl
        );
    }

    // covers: (tooling)
    #[test]
    fn check_flags_unknown_ids() {
        let errs = check(&ids(), &[tag("P9", Rung::Unit)]);
        assert!(
            errs.iter().any(|e| e.contains("unknown spec ID P9")),
            "{errs:?}"
        );
    }

    // covers: (tooling)
    #[test]
    fn check_flags_uncovered_active_and_passes_when_covered() {
        let all: Vec<Tag> = matrix::ACTIVE.iter().map(|(i, r)| tag(i, *r)).collect();
        let spec: BTreeSet<String> = ["P1", "P2", "P3", "P4", "P8"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(check(&spec, &all), Vec::<String>::new());
        let missing: Vec<Tag> = all
            .into_iter()
            .filter(|t| !(t.id == "P4" && t.rung == Rung::Unit))
            .collect();
        let errs = check(&spec, &missing);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].contains("P4"));
    }

    // covers: (tooling)
    #[test]
    fn impl_annotations_are_not_coverage() {
        let spec: BTreeSet<String> = ["P1", "P2", "P3", "P4", "P8"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let tags: Vec<Tag> = matrix::ACTIVE
            .iter()
            .map(|(i, r)| tag(i, if *r == Rung::Unit { Rung::Impl } else { *r }))
            .collect();
        assert!(!check(&spec, &tags).is_empty());
    }

    // covers: (tooling)
    #[test]
    fn render_is_deterministic_and_order_independent() {
        let a = vec![tag("P1", Rung::Unit), tag("P2", Rung::Unit)];
        let b = vec![tag("P2", Rung::Unit), tag("P1", Rung::Unit)];
        let ra = render(&ids(), &a);
        assert_eq!(ra, render(&ids(), &b));
        assert!(ra.contains("covered (1)") && ra.contains("`f.rs:1`"));
    }
}
