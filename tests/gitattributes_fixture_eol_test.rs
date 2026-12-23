//! Gate: tracked files under `tests/` are stored with LF and resolve to `eol=lf` through
//! `.gitattributes`, except files that opt out with `-text` (e.g. the CRLF lexer fixture).
//! Without it a Windows checkout (core.autocrlf) turns fixtures into CRLF and byte-exact asserts
//! such as `src.contains("    let at = 0\n")` fail there. Uses `git ls-files --eol`, so it runs the
//! same on Linux, macOS and Windows.
//! Run: `cargo test --test gitattributes_fixture_eol`

use std::path::Path;
use std::process::Command;

#[test]
fn every_tests_fixture_is_lf_or_opted_out() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // Skip only for a source tarball: no .git and not running in CI.
    if !root.join(".git").exists() && std::env::var_os("CI").is_none() {
        eprintln!("no .git and CI unset; gate skipped");
        return;
    }
    let out = Command::new("git")
        .args(["ls-files", "--eol", "--", "tests"])
        .current_dir(root)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git ls-files --eol failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut seen = 0usize;
    let mut bad: Vec<String> = Vec::new();
    for line in text.lines() {
        // "i/lf    w/lf    attr/text=auto eol=lf \tpath"
        let Some((meta, path)) = line.split_once('\t') else { continue };
        seen += 1;
        let index = meta.split_whitespace().next().unwrap_or("");
        let opted_out = meta.contains("attr/-text");
        if opted_out || index == "i/-text" || index == "i/none" {
            continue; // explicit -text, binary, or empty: no text rule needed
        }
        let work = meta.split_whitespace().nth(1).unwrap_or("");
        if index == "i/crlf" || index == "i/mixed" {
            bad.push(format!("{path}: stored {index} (add a -text rule or convert to LF)"));
        } else if work == "w/crlf" || work == "w/mixed" {
            bad.push(format!("{path}: checked out {work} under an eol=lf rule (stale or unnormalized)"));
        } else if !meta.contains("eol=lf") {
            bad.push(format!("{path}: no eol=lf rule (add one to .gitattributes)"));
        }
    }
    assert!(seen > 100, "expected many tracked tests/ files, got {seen}");
    assert!(
        bad.is_empty(),
        "{} tests/ files violate the eol policy; first 20:\n{}",
        bad.len(),
        bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}
