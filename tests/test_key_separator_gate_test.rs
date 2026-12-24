//! Recorded-file keys use `/` on every OS. `Path::to_string_lossy()` and `display()` keep the OS separator, so a key
//! built as `rel.strip_prefix(base)` then `.to_string_lossy()` / `.display()` converted to an owned `String` reads
//! `a\b` on Windows and matches nothing recorded on macOS or Linux. Build the key with `rel_key` instead
//! (tests/common/rel_key.rs).
//!
//! The scan follows the method chain after `strip_prefix(..)`, over as many lines as it takes: a chain that reaches
//! `.to_string_lossy()` or `.display()` is reported, unless the text is normalized at once
//! (`.to_string_lossy().replace('\\', "/")`). A path that is only printed is reported too: a list of `format!`ed
//! rows is compared with a recorded one as often as a key is, and `rel_key` prints as well.

use std::path::{Path, PathBuf};

/// Files the gate does not scan: itself (its plant snippets hold the pattern) and the helper.
const EXCLUDED: &[&str] = &["tests/test_key_separator_gate_test.rs", "tests/common/rel_key.rs"];

/// Files allowed to keep an OS-separator key. Shrink-only: an entry may be removed, never added.
const ALLOW: &[&str] = &[];

/// 1-based line numbers in `text` where a `strip_prefix(..)` chain becomes text with the separator of the OS.
fn key_violations(text: &str) -> Vec<usize> {
    let code: Vec<&str> = text.lines().map(|l| if l.trim_start().starts_with("//") { "" } else { l }).collect();
    let code = code.join("\n");
    let mut found = Vec::new();
    for (at, call) in code.match_indices("strip_prefix(") {
        let methods = chain(&code[at + call.len() - 1..]);
        let text_at = methods.iter().position(|m| matches!(*m, "to_string_lossy" | "display"));
        if text_at.is_some_and(|i| methods.get(i + 1) != Some(&"replace")) {
            found.push(code[..at].matches('\n').count() + 1);
        }
    }
    found
}

/// The methods called one after the other on the call whose argument list `s` starts with: `(a).b(c)?.d()` is `b`, `d`.
fn chain(s: &str) -> Vec<&str> {
    let mut methods = Vec::new();
    let mut rest = after_arguments(s);
    while let Some(next) = rest.map(|r| r.trim_start().trim_start_matches('?').trim_start()).and_then(|r| r.strip_prefix('.')) {
        let next = next.trim_start();
        let end = next.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(next.len());
        methods.push(&next[..end]);
        rest = after_arguments(&next[end..]);
    }
    methods
}

/// What follows the parenthesized list at the start of `s`. Parentheses in string and character literals do not count.
fn after_arguments(s: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '"' => while chars.next().is_some_and(|(_, c)| if c == '\\' { chars.next().is_some() } else { c != '"' }) {},
            '\'' if s[i..].starts_with("'('") || s[i..].starts_with("')'") || s[i..].starts_with("'\"'") => {
                chars.next();
                chars.next();
            }
            _ => {}
        }
        if depth == 0 {
            return s.get(i + 1..).filter(|_| c == ')');
        }
    }
    None
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_test_builds_a_recorded_key_with_the_os_separator() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    walk(&root.join("tests"), &mut files);
    let mut bad = Vec::new();
    for f in files {
        let rel = f.strip_prefix(root).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
        if EXCLUDED.contains(&rel.as_str()) || ALLOW.contains(&rel.as_str()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        for n in key_violations(&text) {
            bad.push(format!("{rel}:{n}"));
        }
    }
    assert!(bad.is_empty(), "keys built with the OS separator (use rel_key from tests/common/rel_key.rs): {bad:#?}");
}

#[test]
fn the_key_scan_reports_a_planted_os_separator_key_and_not_rel_key() {
    // Must-fail plants: the pre-rel_key forms of the converted sites.
    let plants = [
        "out.insert(p.strip_prefix(base).unwrap().display().to_string(), h);",
        "let rel = f.strip_prefix(root()).unwrap().to_string_lossy().into_owned();",
        "varying.insert(p.strip_prefix(root).unwrap().to_string_lossy().to_string());",
        "let relative = path\n    .strip_prefix(base)\n    .unwrap()\n    .to_string_lossy()\n    .to_string();",
        "hits.push(format!(\"{} {}\", f.strip_prefix(root).unwrap_or(f).display(), n));",
        "extract(text, &f.strip_prefix(root).ok()?.to_string_lossy())",
        "p.strip_prefix(at(\")\", ')')).unwrap().display()",
    ];
    for plant in plants {
        assert_eq!(key_violations(plant).len(), 1, "not reported: {plant}");
    }
    let planted_file = format!("fn a() {{}}\n{}\n", plants[0]);
    assert_eq!(key_violations(&planted_file), vec![2]);
    // Not reported: rel_key, a normalized key, another value on the line, a comment.
    let clean = [
        "out.insert(rel_key(p.strip_prefix(base).unwrap()), h);",
        "let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\\\', \"/\");",
        "hits.push(format!(\"{} {}\", rel_key(f.strip_prefix(root).unwrap()), f.display()));",
        "let x = l.strip_prefix(\"> \").unwrap_or_else(|| panic!(\"{}\", f.display()));",
        "// p.strip_prefix(base).unwrap().display().to_string()",
    ];
    for line in clean {
        assert!(key_violations(line).is_empty(), "wrongly reported: {line}");
    }
}

#[test]
fn the_allow_list_stays_empty() {
    assert!(ALLOW.is_empty(), "the allow-list may only shrink: {ALLOW:?}");
}
