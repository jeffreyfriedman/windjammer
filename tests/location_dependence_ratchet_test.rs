//! Location-dependence ratchet: code generation decides from declarations (the manifest, the source module tree, the
//! output root the driver names), never from what a directory is called or what happens to exist around the build
//! output. Every remaining filesystem probe or file-name read in `src/codegen/` is counted per file here: an
//! `.exists()`, `.is_dir()`, `.is_file()`, `.file_name()` or `.file_stem()` call. The counts in
//! `docs/location-dependence-baseline.toml` are CEILINGS: measured must stay `<=` them (a lower measurement only
//! prints `can tighten`), and with `WJ_RATCHET_BASE` set also `<=` the count at the merge-base. Lower them with
//! `scripts/ratchet-tighten.sh`.
//!
//! Probes of the source module tree through `import_generation/module_position.rs` are the declared module
//! structure and are counted like any other, so moving a decision onto them shows up as a shift between files.

#[path = "common/arch_scan.rs"]
mod arch_scan;
#[path = "common/ratchet.rs"]
mod ratchet;
#[path = "common/scratch.rs"]
mod scratch;

use arch_scan::{compare, format_diff, per_file, Counts};
use std::path::PathBuf;

const BASELINE_PATH: &str = "docs/location-dependence-baseline.toml";
const PROBES: &[&str] = &[".exists()", ".is_dir()", ".is_file()", ".file_name()", ".file_stem()"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Probe calls in `code` (comments and literals already blanked).
fn count_probes(code: &str) -> u64 {
    PROBES.iter().map(|p| code.matches(p).count() as u64).sum()
}

fn is_test_code(rel: &str) -> bool {
    rel.ends_with("_test.rs") || rel.ends_with("/tests.rs") || rel.contains("/tests/")
}

fn measure() -> Counts {
    measure_at(&root())
}

fn measure_at(root: &std::path::Path) -> Counts {
    let files: Vec<_> = arch_scan::load_src_files(root)
        .into_iter()
        .filter(|f| f.rel.starts_with("src/codegen/") && !is_test_code(&f.rel))
        .collect();
    per_file(&files, |f| {
        // `#[cfg(test)] mod tests { .. }` at the end of a file is test code.
        let code = f.code.split("#[cfg(test)]").next().unwrap_or(&f.code);
        count_probes(code)
    })
}

fn load_baseline() -> Counts {
    let text = std::fs::read_to_string(root().join(BASELINE_PATH)).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('"'))
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.trim().trim_matches('"').to_string(), v.trim().parse().ok()?))
        })
        .collect()
}

fn render(counts: &Counts) -> String {
    let total: u64 = counts.values().sum();
    let mut s = format!(
        "# Filesystem probes and file-name reads per file in src/codegen (tests/location_dependence_ratchet_test.rs).\n\
         # CEILINGS: measured <= ceiling; lowered only by scripts/ratchet-tighten.sh; one row per key, blank line between rows.\n\
         # Total: {total}\n\n[location_probes]\n"
    );
    for (k, v) in counts {
        s.push_str(&format!("\n\"{k}\" = {v}\n"));
    }
    s
}

#[test]
fn scanner_counts_probe_calls() {
    assert_eq!(count_probes("a.exists() || b.is_dir() && c.file_name().is_some() || d.is_file() || e.file_stem()"), 5);
    assert_eq!(count_probes("exists(x) || is_dir"), 0);
}

#[test]
fn location_probes_do_not_grow() {
    let head = measure();
    let d = compare(&head, &load_baseline());
    assert!(d.regressions.is_empty(), "filesystem probes grew in src/codegen (decide from declarations):\n{}", format_diff("grew", &d.regressions));
    let tree = scratch::Scratch::new("ratchet-loc-base");
    let v = ratchet::check_against_base("location probes", &root(), ratchet::Ceiling { rel: BASELINE_PATH, format: ratchet::Format::Toml, section: None }, &["src"], tree.path(), &head, &measure_at);
    assert!(v.is_empty(), "filesystem probes rose above the merge-base (add `# ratchet-raise <value>: <reason>` above the row to raise on purpose):\n{}", v.join("\n"));
}

/// A baseline above reality is a note, never a failure; `scripts/ratchet-tighten.sh` lowers it.
#[test]
fn location_probe_baseline_can_tighten() {
    let d = compare(&measure(), &load_baseline());
    ratchet::note_can_tighten("location probes", &d.stale);
}

#[test]
#[ignore]
fn regenerate() {
    let now = measure();
    let d = compare(&now, &load_baseline());
    assert!(d.regressions.is_empty(), "refusing to raise the baseline (raise by hand with a marker):\n{}", format_diff("grew", &d.regressions));
    std::fs::write(root().join(BASELINE_PATH), render(&now)).unwrap();
}
