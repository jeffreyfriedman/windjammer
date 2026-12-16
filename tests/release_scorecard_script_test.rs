//! `scripts/wj/release_scorecard.wj`: the fixtures prove every criterion can turn RED (and GREEN, STALE, MISSING), and the
//! committed page and JSON match the script's definition.
//!
//! Interpreted from the repository checkout; it uses packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or checked out at the
//! repository root). Without it the tests skip and say so.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const WJ_DOCS: &str = env!("CARGO_BIN_EXE_wj-docs");

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ecosystem() -> Option<PathBuf> {
    let dir = match std::env::var("WJ_ECOSYSTEM") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => root().join("windjammer-ecosystem"),
    };
    if dir.join("packages").is_dir() {
        Some(dir)
    } else {
        eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
        None
    }
}

fn run(eco: &Path, flags: &[&str], scratch: Option<&Path>) -> (bool, String) {
    let out = Command::new(WJ)
        .args([
            "run",
            "--interpret",
            "--allow",
            &format!("fs.read={}/**", eco.display()),
        ])
        .arg("scripts/wj/release_scorecard.wj")
        .arg("--")
        .args(flags)
        .args(scratch.map(|d| vec!["--scratch".to_string(), d.display().to_string()]).unwrap_or_default())
        .env("WJ_ECOSYSTEM", eco)
        // the interpreter-beta tracker row runs the fixture tracker with this same binary
        .env("WJ_BIN", WJ)
        // the book rows run `wj-docs gen --out` themselves
        .env("WJ_DOCS", WJ_DOCS)
        .current_dir(root())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn every_criterion_turns_red_green_stale_and_missing() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("scorecard-selftest");
    let (ok, text) = run(&eco, &["--selftest"], Some(scratch.path()));
    assert!(ok, "{text}");
    assert!(text.contains("0 failures"), "{text}");
}

#[test]
fn committed_page_and_json_match_the_definition() {
    let Some(eco) = ecosystem() else { return };
    let (ok, text) = run(&eco, &["--check"], None);
    assert!(
        ok,
        "regenerate with `wj run scripts/wj/release_scorecard.wj -- --write`:\n{text}"
    );
}

/// The book rows are measured on a clean checkout: the script generates its own metrics.json instead of reading a
/// target/docs-gen that nothing in CI builds (a missing file showed both rows MISSING; a stale one showed old numbers).
#[test]
fn book_rows_are_measured_without_a_prebuilt_docs_gen() {
    let Some(eco) = ecosystem() else { return };
    // print mode: no flags
    let (_, text) = run(&eco, &[], None);
    for id in ["book_pages", "features_uncovered"] {
        let line = text
            .lines()
            .find(|l| l.split('\t').nth(1) == Some(id))
            .unwrap_or_else(|| panic!("no {id} row in:\n{text}"));
        assert!(!line.starts_with("MISSING"), "{id} not measured: {line}\n{text}");
    }
}
