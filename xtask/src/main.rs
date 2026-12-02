//! `cargo xtask trace [--check]`: generate and verify `docs/traceability.md`.

mod matrix;
mod trace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const SKIP_DIRS: &[&str] = &["target", ".lake", ".git", "node_modules"];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if !SKIP_DIRS.contains(&name) {
                walk(&p, out)?;
            }
        } else if name.ends_with(".rs") || name.ends_with(".lean") {
            out.push(p);
        }
    }
    Ok(())
}

fn run(check: bool) -> Result<bool, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no workspace root")?
        .to_path_buf();
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let spec_path = root.join("spec/SPEC.md");
    let spec = std::fs::read_to_string(&spec_path).map_err(|e| err(&spec_path, e))?;
    let spec_ids = trace::parse_spec_ids(&spec);

    let mut files = Vec::new();
    for d in ["crates", "formal"] {
        let dir = root.join(d);
        if dir.is_dir() {
            walk(&dir, &mut files).map_err(|e| err(&dir, e))?;
        }
    }
    let mut tags = Vec::new();
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(f).map_err(|e| err(f, e))?;
        tags.extend(trace::scan_text(&rel, &text));
    }

    let rendered = trace::render(&spec_ids, &tags);
    let out_path = root.join("docs/traceability.md");
    if !check {
        std::fs::write(&out_path, &rendered).map_err(|e| err(&out_path, e))?;
        println!("wrote {}", out_path.display());
        return Ok(true);
    }
    let mut errors = trace::check(&spec_ids, &tags);
    match std::fs::read_to_string(&out_path) {
        Ok(cur) if cur == rendered => {}
        _ => errors.push("docs/traceability.md is stale; run `cargo xtask trace`".into()),
    }
    for e in &errors {
        eprintln!("trace: {e}");
    }
    Ok(errors.is_empty())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = match args.as_slice() {
        [c] if c == "trace" => false,
        [c, f] if c == "trace" && f == "--check" => true,
        _ => {
            eprintln!("usage: cargo xtask trace [--check]");
            return ExitCode::from(2);
        }
    };
    match run(check) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("trace: {e}");
            ExitCode::FAILURE
        }
    }
}
