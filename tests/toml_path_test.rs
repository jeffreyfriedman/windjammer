//! `tests/common/toml_path.rs` on Windows-shaped, UNC and Unix paths, parsed back by the `toml` crate. The function is
//! pure text, so every case runs on every OS. A scan keeps test code from writing a path into a TOML basic string:
//! `C:\Users\RUNNER~1\x` there reads `\U` as a unicode escape and the manifest does not parse (Windows CI only).

#[path = "common/toml_path.rs"]
mod toml_path;

use std::path::{Path, PathBuf};
use toml_path::toml_path;

/// What the `toml` crate reads back for `path = <toml_path(p)>`.
fn parsed(p: &str) -> String {
    let text = format!("path = {}\n", toml_path(Path::new(p)));
    let v: toml::Value = toml::from_str(&text).unwrap_or_else(|e| panic!("{text:?} does not parse: {e}"));
    v["path"].as_str().unwrap().to_string()
}

#[test]
fn a_windows_path_is_a_literal_string_that_keeps_every_backslash() {
    assert_eq!(
        toml_path(Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\wj-x-1-0")),
        r"'C:\Users\RUNNER~1\AppData\Local\Temp\wj-x-1-0'"
    );
    assert_eq!(toml_path(Path::new("/tmp/wj x/é")), "'/tmp/wj x/é'");
    assert_eq!(toml_path(Path::new("../core")), "'../core'");
}

#[test]
fn a_path_with_a_quote_becomes_an_escaped_basic_string() {
    assert_eq!(toml_path(Path::new(r"C:\it's\x")), r#""C:\\it's\\x""#);
    assert_eq!(toml_path(Path::new(r#"/tmp/it's "x""#)), r#""/tmp/it's \"x\"""#);
}

#[test]
fn every_shape_of_path_parses_back_to_itself() {
    for p in [
        r"C:\Users\RUNNER~1\AppData\Local\Temp\wj-x-1-0",
        r"\\?\C:\Users\RUNNER~1\x",
        r"\\?\UNC\host\share\dir",
        r"\\host\share\x",
        r"C:\new\table\U0001F600\u00e9\b\f\r",
        r"C:\Jane Doe\é\#1 [x] = {y}",
        r"C:\it's\x",
        r#"C:\say "hi"\x"#,
        r#"/tmp/it's "x" \ y"#,
        "/usr/lib",
        "a\tb",
        "rel/x",
        "",
    ] {
        assert_eq!(parsed(p), p, "{p}");
    }
}

/// The failure the helper exists for: the old spelling does not parse on a Windows path.
#[test]
fn a_windows_path_in_a_basic_string_does_not_parse() {
    let old = format!("path = \"{}\"\n", Path::new(r"C:\Users\RUNNER~1\x").display());
    assert!(toml::from_str::<toml::Value>(&old).is_err(), "{old}");
}

#[test]
fn a_path_no_toml_string_holds_is_refused() {
    for bad in ["a\nb", "a\u{7f}b", "a\rb", "it's\nb"] {
        assert!(
            std::panic::catch_unwind(|| toml_path(Path::new(bad))).is_err(),
            "{bad:?} got a string"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Class gate: no test writes a path into a TOML basic string by hand
// ---------------------------------------------------------------------------------------------

/// TOML keys whose value is a path in the manifests these tests write.
const PATH_KEYS: [&str; 6] = ["path", "root", "dir", "cache", "directory", "home"];

/// Lines that interpolate a value into a basic-string TOML path value: `path = \"{}\"` in an ordinary string, or
/// `path = "{x}"` in a raw string. A placeholder is `{` right after the opening quote, so `path = \"lib.rs\"` and
/// `path = {}` (what `toml_path` fills) are fine, and so is a Rust attribute (`#[path = "{m}.rs"]`), a `let path = `
/// binding and a `//` comment.
fn basic_string_paths(text: &str) -> Vec<usize> {
    let at_key = |before: &str| {
        let word = before.trim_end();
        let binding = ["let", "mut", "const", "static"].iter().any(|k| word.ends_with(k));
        let mid_word = before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.') && !before.ends_with("\\n");
        !(before.ends_with('[') || binding || mid_word)
    };
    let interpolates = |l: &str| {
        PATH_KEYS.iter().any(|key| {
            [format!("{key} = \\\"{{"), format!("{key} = \"{{")]
                .iter()
                .any(|pat| l.match_indices(pat.as_str()).any(|(at, _)| at_key(&l[..at])))
        })
    };
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim_start().starts_with("//") && interpolates(l))
        .map(|(i, _)| i + 1)
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .flatten()
    {
        let p = e.path();
        if p.is_dir() {
            if e.file_name() != "target" {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_test_writes_a_path_into_a_toml_basic_string() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("tests"), &mut files);
    assert!(
        files.len() > 500,
        "only {} files scanned: the gate would be vacuous",
        files.len()
    );
    let this = root.join("tests/toml_path_test.rs"); // holds the planted lines below
    let mut found = Vec::new();
    let mut users = 0;
    for f in files.iter().filter(|f| **f != this) {
        let text = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        users += text.matches("toml_path(").count();
        found.extend(
            basic_string_paths(&text)
                .into_iter()
                .map(|n| format!("{}:{n}", f.display())),
        );
    }
    assert!(
        users >= 40,
        "only {users} toml_path( calls seen: the scan is not reading the manifests it guards"
    );
    assert!(
        found.is_empty(),
        "write the value with toml_path (tests/common/toml_path.rs), which is right on every OS:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_basic_string_scan_sees_planted_lines() {
    let planted = [
        "let a = 1;",
        r#"let t = format!("[dependencies]\nlib = {{ path = \"{}\" }}\n", d.display());"#,
        r#"let u = format!("dep = {{ path = \"{core_path}\" }}");"#,
        r##"let v = format!(r#"rt = {{ path = "{runtime_str}" }}"#);"##,
        r#"let w = format!("[a]\npath = \"{}\"\npackage = \"x\"\n", d.display());"#,
        r#"let x = format!("[x]\nroot = \"{}\"\n", d.display());"#,
    ]
    .join("\n");
    assert_eq!(basic_string_paths(&planted), [2, 3, 4, 5, 6]);
    let fine = [
        r#"let t = format!("lib = {{ path = {} }}", toml_path(&d));"#,
        r#"let t = format!("[lib]\npath = \"lib.rs\"\n");"#,
        r#"#[path = "{m}.rs"]"#,
        r##"let decls = format!("#[path = \"{m}.rs\"] mod {m};");"##,
        r#"let path = "{x}";"#,
        r#"let my_path = format!("a/{x}");"#,
        r#"    local_path = "{x}""#,
        r#"// let t = format!("lib = {{ path = \"{}\" }}", d.display());"#,
        r#"let t = format!("name = \"{}\"", d.display());"#,
    ]
    .join("\n");
    assert!(basic_string_paths(&fine).is_empty(), "{:?}", basic_string_paths(&fine));
}
