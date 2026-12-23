//! Gate: every tracked file under `tests/` that tests may read as text resolves to `eol=lf`
//! through `.gitattributes`. Without it a Windows checkout (core.autocrlf) turns fixtures into
//! CRLF and byte-exact asserts such as `src.contains("    let at = 0\n")` fail there.
//! Uses `git check-attr`, so it runs the same on Linux, macOS and Windows.
//! Run: `cargo test --test gitattributes_fixture_eol`

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Extensions that are real binaries: no text rule is required for them.
const BINARY_EXT: &[&str] = &["gz", "png", "jpg", "jpeg", "gif", "wasm", "bin", "ico", "zip"];

fn git(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

#[test]
fn every_tests_fixture_resolves_to_eol_lf() {
    let Some(listing) = git(&["ls-files", "-z", "--", "tests"]) else {
        eprintln!("not a git checkout (or no git); gate skipped");
        return;
    };
    let files: Vec<String> = listing
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .filter(|f| {
            let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
            !BINARY_EXT.contains(&ext.to_ascii_lowercase().as_str())
        })
        .collect();
    assert!(files.len() > 100, "expected many tracked tests/ files, got {}", files.len());

    let mut child = Command::new("git")
        .args(["check-attr", "-z", "--stdin", "eol"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn git check-attr");
    let mut stdin = child.stdin.take().unwrap();
    let input: Vec<u8> = files.iter().flat_map(|f| f.bytes().chain([0u8])).collect();
    let writer = std::thread::spawn(move || {
        stdin.write_all(&input).unwrap();
    });
    let out = child.wait_with_output().expect("git check-attr");
    writer.join().unwrap();
    assert!(out.status.success(), "git check-attr failed");

    // -z output: path NUL attr NUL value NUL, repeated.
    let parts: Vec<&[u8]> = out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    let mut missing: Vec<String> = Vec::new();
    for chunk in parts.chunks(3) {
        if chunk.len() == 3 && chunk[2] != b"lf" {
            missing.push(String::from_utf8_lossy(chunk[0]).into_owned());
        }
    }
    if !missing.is_empty() {
        let mut dirs: Vec<String> = missing
            .iter()
            .map(|f| f.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default())
            .collect();
        dirs.sort();
        dirs.dedup();
        panic!(
            "{} tests/ files do not resolve to eol=lf; add a `<dir>/** text eol=lf` rule to .gitattributes. Directories: {:?}",
            missing.len(),
            dirs.iter().take(20).collect::<Vec<_>>()
        );
    }
}
