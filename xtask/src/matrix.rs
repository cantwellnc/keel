//! The required-rung matrix, mirrored from the "Traceability" table in
//! `docs/METHODOLOGY.md`. A unit test parses that markdown and asserts equality with
//! [`MATRIX`], so the two cannot drift silently.

/// Verification rungs. `ModelBounded` is the in-Rust bounded explorer standing in for
/// the Veil model; `Impl` is an implementation-site annotation (never coverage).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rung {
    Proof,
    Model,
    ModelBounded,
    Inductive,
    Dst,
    Unit,
    Impl,
}

impl Rung {
    pub fn label(self) -> &'static str {
        match self {
            Rung::Proof => "proof",
            Rung::Model => "model",
            Rung::ModelBounded => "model (bounded, in-Rust stand-in)",
            Rung::Inductive => "inductive",
            Rung::Dst => "dst",
            Rung::Unit => "unit/property",
            Rung::Impl => "impl annotation (not coverage)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Req {
    /// `●` required
    Required,
    /// `○` stretch goal
    Stretch,
    /// `–` not applicable
    NotApplicable,
}

/// Matrix columns, in the order they appear in METHODOLOGY.md.
pub const MATRIX_RUNGS: [Rung; 5] = [
    Rung::Proof,
    Rung::Model,
    Rung::Inductive,
    Rung::Dst,
    Rung::Unit,
];

use Req::{NotApplicable as N, Required as R, Stretch as S};

/// Columns: Proof, Model, Inductive, DST, Unit. Row ids may be ranges ("L1–L4").
pub const MATRIX: &[(&str, [Req; 5])] = &[
    ("P1", [R, R, R, R, R]),
    ("P2", [R, R, R, R, R]),
    ("P3", [R, R, R, R, R]),
    ("P4", [R, R, S, R, R]),
    ("P5", [S, R, S, R, R]),
    ("P6", [N, R, N, R, R]),
    ("P7", [N, N, N, R, R]),
    ("P8", [R, N, N, R, R]),
    ("L1–L4", [N, R, N, R, N]),
];

/// Requirements that are ENFORCED by `trace --check`. Everything else in the matrix is
/// shown as "planned" and not enforced.
///
/// To activate a rung for an ID: add `(id, rung)` here in the same change that adds
/// the coverage (tests/proof/model carrying a `covers:` tag), then regenerate
/// `docs/traceability.md`. `Rung::ModelBounded` entries require that the ID's Model
/// cell is Required in the matrix (the explorer is a stand-in for it).
pub const ACTIVE: &[(&str, Rung)] = &[
    ("P1", Rung::Unit),
    ("P2", Rung::Unit),
    ("P3", Rung::Unit),
    ("P4", Rung::Unit),
    ("P8", Rung::Unit),
    ("P1", Rung::ModelBounded),
    ("P2", Rung::ModelBounded),
    ("P3", Rung::ModelBounded),
];

/// Sort key: P, L, R, A families, then numeric.
pub fn id_key(id: &str) -> (u8, u32) {
    let fam = match id.as_bytes().first() {
        Some(b'P') => 0,
        Some(b'L') => 1,
        Some(b'R') => 2,
        Some(b'A') => 3,
        _ => 4,
    };
    (fam, id.get(1..).and_then(|n| n.parse().ok()).unwrap_or(0))
}

/// "L1–L4" (en dash or hyphen) -> [L1, L2, L3, L4]; "P1" -> [P1].
pub fn expand_ids(cell: &str) -> Vec<String> {
    let cell = cell.trim();
    let parts: Vec<&str> = cell.split(['–', '-']).map(str::trim).collect();
    if let [a, b] = parts.as_slice() {
        let fam = a.get(..1).unwrap_or("");
        let lo = a.get(1..).and_then(|n| n.parse::<u32>().ok());
        let hi = b.get(1..).and_then(|n| n.parse::<u32>().ok());
        if let (Some(lo), Some(hi)) = (lo, hi) {
            return (lo..=hi).map(|n| format!("{fam}{n}")).collect();
        }
    }
    vec![cell.to_string()]
}

#[cfg(test)]
fn parse_cell(cell: &str) -> Req {
    let c = cell.trim();
    if c.starts_with('●') {
        Req::Required
    } else if c.starts_with('○') {
        Req::Stretch
    } else {
        Req::NotApplicable
    }
}

/// Parse the matrix table out of METHODOLOGY.md, expanded to one row per ID.
#[cfg(test)]
pub fn parse_matrix_md(md: &str) -> Vec<(String, [Req; 5])> {
    let mut out = Vec::new();
    let mut in_table = false;
    for line in md.lines() {
        let t = line.trim();
        if !in_table {
            in_table = t.starts_with("| ID |") && t.contains("Proof");
            continue;
        }
        if !t.starts_with('|') {
            break;
        }
        let cells: Vec<&str> = t.trim_matches('|').split('|').collect();
        if cells.len() != 6 || cells[0].trim_start().starts_with("--") {
            continue;
        }
        let mut arr = [Req::NotApplicable; 5];
        for (slot, c) in arr.iter_mut().zip(&cells[1..]) {
            *slot = parse_cell(c);
        }
        for id in expand_ids(cells[0]) {
            out.push((id, arr));
        }
    }
    out
}

/// The code table expanded to one row per ID.
pub fn code_matrix() -> Vec<(String, [Req; 5])> {
    MATRIX
        .iter()
        .flat_map(|(id, reqs)| expand_ids(id).into_iter().map(move |i| (i, *reqs)))
        .collect()
}

/// Requirement for (id, rung) in the matrix.
pub fn requirement(id: &str, rung: Rung) -> Req {
    let Some(col) = MATRIX_RUNGS.iter().position(|r| *r == rung) else {
        return Req::NotApplicable;
    };
    code_matrix()
        .into_iter()
        .find(|(i, _)| i == id)
        .map(|(_, reqs)| reqs[col])
        .unwrap_or(Req::NotApplicable)
}

pub fn is_active(id: &str, rung: Rung) -> bool {
    ACTIVE.iter().any(|(i, r)| *i == id && *r == rung)
}

#[cfg(test)]
mod tests {
    use super::*;

    // covers: (tooling)
    #[test]
    fn code_matrix_equals_methodology_md() {
        let md = include_str!("../../docs/METHODOLOGY.md");
        let parsed = parse_matrix_md(md);
        assert!(!parsed.is_empty(), "matrix not found in METHODOLOGY.md");
        assert_eq!(
            parsed,
            code_matrix(),
            "xtask/src/matrix.rs drifted from METHODOLOGY.md"
        );
    }

    // covers: (tooling)
    #[test]
    fn active_entries_are_required_in_matrix() {
        for (id, rung) in ACTIVE {
            let rung = if *rung == Rung::ModelBounded {
                Rung::Model
            } else {
                *rung
            };
            assert_eq!(requirement(id, rung), Req::Required, "{id} {rung:?}");
        }
    }

    // covers: (tooling)
    #[test]
    fn expands_ranges() {
        assert_eq!(expand_ids("L1–L4"), ["L1", "L2", "L3", "L4"]);
        assert_eq!(expand_ids("P1"), ["P1"]);
    }

    // covers: (tooling)
    #[test]
    fn parses_fixture_matrix() {
        let md = "| ID | Proof | Model | I | D | U |\n|----|----|----|----|----|----|\n| P1 | ● x | ○ | – | ● | ● |\n\nrest";
        let rows = parse_matrix_md(md);
        assert_eq!(rows, vec![("P1".to_string(), [R, S, N, R, R])]);
    }
}
