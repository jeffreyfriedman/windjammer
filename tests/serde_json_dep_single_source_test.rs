//! Gate: generated Cargo manifests take their `serde_json` dependency from one place,
//! `src/codegen/manifest_deps.rs` (`SERDE_JSON_DEP`, with `float_roundtrip`). A second `serde_json =`
//! literal anywhere else in `src/` would let one emitter drift back to a parser that is not correctly
//! rounded while the others stay right, and no behavior test sees it: the runtime crate enables the
//! feature itself, so Cargo's feature unification hides the missing line.

use std::fs;
use std::path::{Path, PathBuf};

const HOME: &str = "src/codegen/manifest_deps.rs";

/// Lines of `text` that spell a `serde_json` dependency entry: `serde_json`, optional spaces, then `=` that
/// is not `==`. Escaped forms inside string literals (`\"serde_json = ...`) match too.
fn dep_literals(text: &str) -> Vec<(usize, String)> {
    let mut hits = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find("serde_json") {
            let after = rest[at + "serde_json".len()..].trim_start();
            let ident_before = rest[..at].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_');
            if !ident_before && after.starts_with('=') && !after.starts_with("==") {
                hits.push((i + 1, line.trim().to_string()));
                break;
            }
            rest = &rest[at + "serde_json".len()..];
        }
    }
    hits
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `serde_json =` literal in src/ outside the one home, as `path:line: text`.
fn strays(src: &Path) -> Vec<String> {
    let mut files = Vec::new();
    rust_files(src, &mut files);
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let rel = f.strip_prefix(root()).unwrap_or(&f).to_string_lossy().replace('\\', "/");
        if rel == HOME {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap();
        out.extend(dep_literals(&text).into_iter().map(|(n, l)| format!("{rel}:{n}: {l}")));
    }
    out
}

#[test]
fn serde_json_dependency_line_has_one_home_in_src() {
    let found = strays(&root().join("src"));
    assert!(
        found.is_empty(),
        "generated manifests must use codegen::manifest_deps::SERDE_JSON_DEP, not their own serde_json line:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_home_defines_serde_json_dep_with_float_roundtrip() {
    let text = fs::read_to_string(root().join(HOME)).unwrap();
    let defs: Vec<&str> = text.lines().filter(|l| l.contains("const SERDE_JSON_DEP")).collect();
    assert_eq!(defs.len(), 1, "{HOME} must define SERDE_JSON_DEP exactly once");
    assert!(defs[0].contains("float_roundtrip"), "SERDE_JSON_DEP lost float_roundtrip: {}", defs[0]);
}

/// Must-fail self-test: the scanner flags every spelling an emitter has used, raw and escaped, and leaves
/// code that only calls serde_json alone.
#[test]
fn scanner_flags_planted_serde_json_literals() {
    for planted in [
        "serde_json = \"1.0\"",
        "serde_json = {{ version = \"1.0\" }}",
        "deps.push(\"serde_json = \\\"1.0\\\"\".to_string());",
        "    serde_json=\"1\"",
        "let x = 1; let s = \"serde_json = { version = \\\"1.0\\\" }\";",
    ] {
        assert_eq!(dep_literals(planted).len(), 1, "scanner missed: {planted}");
    }
    for clean in [
        "serde_json::to_string(&v)",
        "use serde_json::Value;",
        "if serde_json == other {}",
        "let my_serde_json = 3;",
        "// serde_json writes valid UTF-8",
    ] {
        assert!(dep_literals(clean).is_empty(), "false positive: {clean}");
    }
    // A planted file in a copy of a source tree is reported with its path and line.
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("x")).unwrap();
    fs::write(t.path().join("x/emit.rs"), "fn f() -> &'static str {\n    \"serde_json = \\\"1.0\\\"\"\n}\n").unwrap();
    let found = strays(t.path());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("emit.rs:2: \"serde_json = \\\"1.0\\\"\""), "{found:?}");
}
