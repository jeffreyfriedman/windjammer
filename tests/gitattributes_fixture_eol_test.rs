//! Gate: every tracked text file is stored with LF and resolves to `eol=lf` through
//! `.gitattributes`, except files that opt out with `-text` (e.g. the CRLF lexer fixture).
//! Without it a Windows checkout (core.autocrlf) turns sources, docs and fixtures into CRLF and byte-exact asserts
//! such as `src.contains("    let at = 0\n")` fail there. Uses `git ls-files --eol`, so it runs the
//! same on Linux, macOS and Windows: a missing rule is red on every OS.
//! Run: `cargo test --test gitattributes_fixture_eol`

use std::path::Path;
use std::process::Command;

/// What is wrong with one `git ls-files --eol` line (`i/lf    w/lf    attr/text=auto eol=lf \tpath`), if anything.
fn finding(line: &str) -> Option<String> {
    let (meta, path) = line.split_once('\t')?;
    let mut columns = meta.split_whitespace();
    let index = columns.next().unwrap_or("");
    let work = columns.next().unwrap_or("");
    if meta.contains("attr/-text") || matches!(index, "i/-text" | "i/none" | "i/") {
        return None; // explicit -text, binary, empty, or not a file (a link): no text rule needed
    }
    if index == "i/crlf" || index == "i/mixed" {
        return Some(format!(
            "{path}: stored {index} (add a -text rule or convert to LF)"
        ));
    }
    if !meta.contains("eol=lf") {
        return Some(format!(
            "{path}: no eol=lf rule (add one to .gitattributes)"
        ));
    }
    if work == "w/crlf" || work == "w/mixed" {
        return Some(format!(
            "{path}: checked out {work} before the eol=lf rule applied (delete the file and run `git checkout -- {path}`)"
        ));
    }
    None
}

#[test]
fn every_tracked_text_file_is_lf_or_opted_out() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // Skip only for a source tarball: no .git and not running in CI.
    if !root.join(".git").exists() && std::env::var_os("CI").is_none() {
        eprintln!("no .git and CI unset; gate skipped");
        return;
    }
    let out = Command::new("git")
        .args(["ls-files", "--eol"])
        .current_dir(root)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git ls-files --eol failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.lines().count() > 100,
        "expected many tracked files, got:\n{text}"
    );
    let bad: Vec<String> = text.lines().filter_map(finding).collect();
    assert!(
        bad.is_empty(),
        "{} files violate the eol policy; first 20:\n{}",
        bad.len(),
        bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn each_violation_is_named_by_its_own_cause() {
    let of = |meta: &str| finding(&format!("{meta} \ttests/x.txt"));
    for fine in [
        "i/lf    w/lf    attr/text=auto eol=lf",
        "i/lf    w/lf    attr/text eol=lf",
        "i/crlf  w/crlf  attr/-text",
        "i/-text w/-text attr/text=auto eol=lf",
        "i/none  w/none  attr/text=auto eol=lf",
        "i/      w/      attr/",
    ] {
        assert_eq!(of(fine), None, "{fine}");
    }
    for (meta, cause) in [
        ("i/crlf  w/crlf  attr/text=auto eol=lf", "stored i/crlf"),
        ("i/mixed w/mixed attr/text=auto eol=lf", "stored i/mixed"),
        ("i/lf    w/lf    attr/", "no eol=lf rule"),
        ("i/lf    w/crlf  attr/", "no eol=lf rule"),
        ("i/lf    w/crlf  attr/text eol=crlf", "no eol=lf rule"),
        (
            "i/lf    w/crlf  attr/text=auto eol=lf",
            "checked out w/crlf",
        ),
    ] {
        let got = of(meta).unwrap_or_default();
        assert!(got.contains(cause), "{meta}: {got}");
    }
}
