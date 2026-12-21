//! One Windjammer type formatter: `parser::type_format::format_wj_type` is the only function that renders a
//! parser `Type` as text.
//!
//! A second formatter is a second exhaustive `match` over `Type`. Each new `Type` variant then breaks every
//! copy (the language server stopped compiling when `Type::ClosureTrait` landed) and the copies drift
//! (hover once showed `int32` where every other surface said `i32`). Callers use
//! `windjammer::type_display::format_wj_type`, also exported as `windjammer::ide_analysis::format_wj_type`.
//!
//! Counted: functions named `format_type`, `format_wj_type` or `type_to_string` under `src/` and
//! `crates/*/src/`, outside `src/parser/type_format.rs`. The count is 0 and has no baseline file. `src/wjsl/` is
//! excluded because it renders the shader language's own `Type` enum, not the parser's.

#[path = "common/arch_scan.rs"]
mod arch_scan;

use std::path::{Path, PathBuf};

const FORMATTER_NAMES: &[&str] = &["format_type", "format_wj_type", "type_to_string"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Names of formatter functions declared in `code` (comments and literals already blanked).
fn formatter_decls(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    for name in FORMATTER_NAMES {
        let pat = format!("fn {name}");
        let mut from = 0;
        while let Some(pos) = code[from..].find(&pat) {
            let at = from + pos;
            from = at + pat.len();
            let before_ok = !code[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let after = code[from..].chars().next();
            let after_ok = !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if before_ok && after_ok {
                found.push((*name).to_string());
            }
        }
    }
    found
}

/// `(relative path, name)` of every formatter declared outside the canonical module, under `scan_root`.
fn stray_formatters(scan_root: &Path, dirs: &[PathBuf]) -> Vec<(String, String)> {
    let mut paths = Vec::new();
    for d in dirs {
        arch_scan::collect_rs(d, &mut paths);
    }
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        let rel = p.strip_prefix(scan_root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        if rel == "src/parser/type_format.rs" || rel.starts_with("src/wjsl/") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else { continue };
        for name in formatter_decls(&arch_scan::strip_code(&raw)) {
            out.push((rel.clone(), name));
        }
    }
    out
}

fn workspace_src_dirs(r: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![r.join("src")];
    if let Ok(rd) = std::fs::read_dir(r.join("crates")) {
        let mut crates: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path().join("src")).filter(|p| p.is_dir()).collect();
        crates.sort();
        dirs.extend(crates);
    }
    dirs
}

#[test]
fn scanner_finds_planted_formatter_copy() {
    let code = "pub fn format_type(ty: &Type) -> String { String::new() }\n\
                fn type_to_string(&self, t: &Type) -> String { String::new() }\n\
                fn my_format_type() {} fn format_type_all() {}";
    assert_eq!(formatter_decls(code), vec!["format_type".to_string(), "type_to_string".to_string()]);
}

#[test]
fn planted_copy_in_a_tree_goes_red() {
    let dir = std::env::temp_dir().join(format!("wj_type_formatter_fixture_{}", std::process::id()));
    let src = dir.join("crates/fake-lsp/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("hover.rs"), "fn format_type(ty: &Type) -> String { match ty { _ => String::new() } }\n").unwrap();
    let found = stray_formatters(&dir, &workspace_src_dirs(&dir));
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(found, vec![("crates/fake-lsp/src/hover.rs".to_string(), "format_type".to_string())]);
}

#[test]
fn only_type_format_formats_types() {
    let r = root();
    let found = stray_formatters(&r, &workspace_src_dirs(&r));
    assert!(
        found.is_empty(),
        "a second Type formatter appeared; call windjammer::type_display::format_wj_type instead:\n{}",
        found.iter().map(|(f, n)| format!("  {f}: fn {n}")).collect::<Vec<_>>().join("\n")
    );
}
