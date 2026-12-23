//! Git-spawn gate: no code in `src/` starts git itself. Every git child process is built by `src/git.rs`, which
//! gives git a path it can read (Git for Windows does not read `\\?\C:\...`, what `canonicalize` returns). A raw
//! `Command::new("git")` anywhere else would hide a verbatim-root failure again.
//!
//! The scanner looks at the whole text of each file (so `Command::new(\n "git")` is seen), skips comments, and flags
//! `Command::new(` followed by a string literal naming git (`"git"`, `"git.exe"`, `"git.cmd"`, any case) or by an
//! identifier that is, or ends in, `git` (`Command::new(git)`). `scanner_flags_planted_raw_spawns` is the must-fail
//! check: the scanner has to turn red on planted cases, so the gate cannot go quiet by a regex that matches nothing.

use regex::Regex;
use std::path::{Path, PathBuf};

/// The one file allowed to start git.
const SHARED_MODULE: &str = "src/git.rs";

fn pattern() -> Regex {
    Regex::new(r#"(?i)\bCommand\s*::\s*new\s*\(\s*(?:"git(?:\.exe|\.cmd)?"|[A-Za-z0-9_]*git[A-Za-z0-9_]*\b)"#).unwrap()
}

/// Source text with `//` comments blanked (same length, so line numbers hold). Strings are left alone: a `//` inside
/// a string literal blanks the rest of that line, which can only hide a spawn written after it on the same line.
fn without_line_comments(text: &str) -> String {
    text.lines()
        .map(|l| match l.find("//") {
            Some(i) => format!("{}{}", &l[..i], " ".repeat(l.len() - i)),
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 1-based line numbers of raw git spawns in `text`.
fn raw_git_spawns(text: &str) -> Vec<usize> {
    let clean = without_line_comments(text);
    pattern().find_iter(&clean).map(|m| clean[..m.start()].matches('\n').count() + 1).collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_raw_git_spawn_outside_the_shared_module() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    assert!(files.len() > 100, "the scan found only {} files under src/", files.len());
    let mut found = Vec::new();
    for f in files {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if rel == SHARED_MODULE {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for line in raw_git_spawns(&text) {
            found.push(format!("{rel}:{line}"));
        }
    }
    assert!(found.is_empty(), "start git through crate::git (src/git.rs), not Command::new(\"git\"): {found:?}");
}

#[test]
fn scanner_flags_planted_raw_spawns() {
    for planted in [
        "let c = Command::new(\"git\");",
        "std::process::Command::new(\"git\").arg(\"-C\");",
        "process::Command::new(\"git.exe\")",
        "Command::new( \"GIT\" )",
        "Command::new(\n    \"git\")",
        "let c = std::process::Command::new(git);",
        "Command :: new(git_bin)",
    ] {
        assert_eq!(raw_git_spawns(planted).len(), 1, "not flagged: {planted}");
    }
    assert_eq!(raw_git_spawns("a\nb\nCommand::new(\"git\")"), [3], "line number");
}

#[test]
fn scanner_ignores_what_is_not_a_git_spawn() {
    for ok in [
        "Command::new(\"tar\")",
        "Command::new(\"cargo\")",
        "// Command::new(\"git\") in a comment",
        "crate::git::command([\"status\"], None)",
        "Command::new(program)",
        "Command::new(\"gitk\")",
    ] {
        assert!(raw_git_spawns(ok).is_empty(), "flagged: {ok}");
    }
}
