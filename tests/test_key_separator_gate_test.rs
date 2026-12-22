//! Recorded-file keys use `/` on every OS. `Path::to_string_lossy()` and `display()` keep the OS separator, so a key
//! built as `rel.strip_prefix(base)` then `.to_string_lossy()` / `.display()` converted to an owned `String` reads
//! `a\b` on Windows and matches nothing recorded on macOS or Linux. Build the key with `rel_key` instead
//! (tests/common/rel_key.rs).
//!
//! The scan is per line: `strip_prefix(` followed later on the same line by `.to_string_lossy()` or `.display()` and
//! then `.to_string()` or `.into_owned()`. A path printed in a message (`display()` inside `format!`, no owned
//! `String`) and a key that is normalized afterwards (`.to_string_lossy().replace('\\', "/")`) are not reported.

use std::path::{Path, PathBuf};

/// Files the gate does not scan: itself (its plant snippets hold the pattern) and the helper.
const EXCLUDED: &[&str] = &["tests/test_key_separator_gate_test.rs", "tests/common/rel_key.rs"];

/// Files allowed to keep an OS-separator key. Shrink-only: an entry may be removed, never added.
const ALLOW: &[&str] = &[];

/// 1-based line numbers in `text` that build an OS-separator key from `strip_prefix(..)`.
fn key_violations(_file: &str, text: &str) -> Vec<usize> {
    const CONVERT: [&str; 2] = [".to_string_lossy()", ".display()"];
    const OWNED: [&str; 2] = [".to_string()", ".into_owned()"];
    let mut found = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let Some(at) = line.find("strip_prefix(") else { continue };
        let rest = &line[at..];
        let hit = CONVERT.iter().any(|c| {
            rest.match_indices(c).any(|(j, _)| OWNED.iter().any(|o| rest[j + c.len()..].starts_with(o)))
        });
        if hit {
            found.push(i + 1);
        }
    }
    found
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
        for n in key_violations(&rel, &text) {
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
    ];
    for plant in plants {
        assert_eq!(key_violations("planted.rs", plant), vec![1], "not reported: {plant}");
    }
    let planted_file = format!("fn a() {{}}\n{}\n", plants[0]);
    assert_eq!(key_violations("planted.rs", &planted_file), vec![2]);
    // Not keys: rel_key, a normalized key, a path in a message, a comment.
    let clean = [
        "out.insert(rel_key(p.strip_prefix(base).unwrap()), h);",
        "let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\\\', \"/\");",
        "hits.push(format!(\"{} {}\", f.strip_prefix(root).unwrap().display(), n));",
        "// p.strip_prefix(base).unwrap().display().to_string()",
    ];
    for line in clean {
        assert!(key_violations("clean.rs", line).is_empty(), "wrongly reported: {line}");
    }
}

#[test]
fn the_allow_list_stays_empty() {
    assert!(ALLOW.is_empty(), "the allow-list may only shrink: {ALLOW:?}");
}
