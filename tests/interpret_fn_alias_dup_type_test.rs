#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! A function imported under another name (`use crate::bag::first_of as uno`) is found when two modules declare a type
//! of the same name. The interpreter keys such types by module, and the written call name `uno` was keyed through the
//! import to the function's own name `first_of`, which the calling module does not hold. Must-fail: take the
//! `declared` check out of `resolve_in_module` (`src/interpreter/call.rs`) and the first test goes red.

use std::fs;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// A package with `bag::Bag` (and `first_of(Bag)`), a second `Bag` in `other` when `second_bag`, and a `main` that
/// calls `first_of` through `import`.
fn run(second_bag: bool, import: &str, call: &str) -> (bool, String) {
    let dir = tempfile::TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut files = vec![
        ("wj.toml", "[package]\nname = \"alias_probe\"\nversion = \"0.1.0\"\n".to_string()),
        ("src/bag.wj", "pub struct Bag { pub n: int }\n\npub fn first_of(b: Bag) -> int { b.n }\n".to_string()),
        (
            "src/main.wj",
            format!("use crate::bag::Bag\n{import}\n\nfn main() {{\n    let b = Bag {{ n: 7 }}\n    println(\"${{{call}(b)}}\")\n}}\n"),
        ),
    ];
    if second_bag {
        files.push(("src/other.wj", "pub struct Bag { pub s: string }\n".to_string()));
    }
    for (rel, text) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint", "src/main.wj"])
        .current_dir(dir.path())
        .env_remove("WJ_AGENT")
        .output()
        .unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn a_renamed_function_import_is_found_when_two_modules_declare_bag() {
    let (ok, text) = run(true, "use crate::bag::first_of as uno", "uno");
    assert!(ok, "the aliased function must be found:\n{text}");
    assert!(text.contains('7'), "{text}");
}

#[test]
fn the_same_import_without_a_second_bag_runs() {
    let (ok, text) = run(false, "use crate::bag::first_of as uno", "uno");
    assert!(ok, "{text}");
}

#[test]
fn an_unrenamed_import_runs_with_two_bags() {
    let (ok, text) = run(true, "use crate::bag::first_of", "first_of");
    assert!(ok, "{text}");
}
