//! A `pub const` imported from a sibling module reads as its value under `wj test --interpret` in a package with a
//! `wj.toml`, whichever way the `use` is spelled. Without a manifest a file is its own program (the compiled loop never
//! climbs to a parent either), so `crate::` paths into sibling folders do not exist: reading one is an error naming it,
//! never a function value that compares greater than every number.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn text(o: &Output) -> String {
    format!("status {:?}\n--- stdout\n{}\n--- stderr\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn interpret(dir: &Path) -> Output {
    Command::new(WJ).args(["test", "--interpret", "."]).current_dir(dir).env_remove("WJ_CAPS").env_remove("WJ_AGENT").output().unwrap()
}

/// `src/mod.wj` -> `deck/mod.wj` -> `rules.wj` (the const) and `rules_test.wj` (the test); a `wj.toml` when `manifest`.
fn package(dir: &Path, test_body: &str, manifest: bool) {
    if manifest {
        write(&dir.join("wj.toml"), "[package]\nname = \"cardgame\"\nversion = \"0.1.0\"\n\n[lib]\n");
    }
    write(&dir.join("src/mod.wj"), "pub mod deck\n");
    write(&dir.join("src/deck/mod.wj"), "pub mod rules\npub mod rules_test\n");
    write(&dir.join("src/deck/rules.wj"), "pub const HAND_SIZE: i32 = 3\n\npub fn deal() -> i32 {\n    7\n}\n");
    write(&dir.join("src/deck/rules_test.wj"), test_body);
}

const LOOP: &str = r#"use crate::deck::rules::HAND_SIZE

pub fn test_loop() {
    let mut i = 0
    while i < HAND_SIZE {
        i = i + 1
        assert(i < 100, "i passed 100 while looping to HAND_SIZE")
    }
    assert(i == 3, "the loop ran HAND_SIZE times")
}
"#;

#[test]
fn imported_const_is_its_value_in_a_package() {
    let dir = Scratch::new("imported-const");
    package(dir.path(), LOOP, true);
    let o = interpret(dir.path());
    assert!(o.status.success(), "the loop must run HAND_SIZE (3) times\n{}", text(&o));
}

#[test]
fn const_import_across_folders_without_a_manifest_is_an_error_naming_it() {
    let dir = Scratch::new("imported-const-nomanifest");
    package(dir.path(), LOOP, false);
    let o = interpret(dir.path());
    let t = text(&o);
    assert!(!o.status.success(), "{t}");
    assert!(t.contains("crate::deck::rules::HAND_SIZE"), "the error names the import\n{t}");
    assert!(!t.contains("i passed 100"), "the loop must not run\n{t}");
}

#[test]
fn imported_const_value_is_checked_not_assumed() {
    let dir = Scratch::new("imported-const-mut");
    package(dir.path(), &LOOP.replace("i == 3", "i == 4"), true);
    let o = interpret(dir.path());
    assert!(!o.status.success(), "a wrong expectation must fail\n{}", text(&o));
}

#[test]
fn braced_and_used_in_an_expression_import_has_the_same_value() {
    let dir = Scratch::new("imported-const-braced");
    package(
        dir.path(),
        "use crate::deck::rules::{HAND_SIZE, deal}\n\npub fn test_expr() {\n    let total = HAND_SIZE + deal()\n    assert(total == 10, \"HAND_SIZE + deal() is 10\")\n}\n",
        true,
    );
    let o = interpret(dir.path());
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn const_import_from_a_module_the_program_lacks_is_an_error_naming_it() {
    let dir = Scratch::new("imported-const-missing");
    write(
        &dir.join("lone/lone_test.wj"),
        "use crate::nothing::LIMIT\n\npub fn test_it() {\n    let mut i = 0\n    while i < LIMIT {\n        i = i + 1\n        assert(i < 100, \"looped past 100\")\n    }\n}\n",
    );
    let o = interpret(&dir.join("lone"));
    let t = text(&o);
    assert!(!o.status.success(), "{t}");
    assert!(t.contains("crate::nothing::LIMIT"), "the error names the import\n{t}");
    assert!(!t.contains("looped past 100"), "the loop must not run\n{t}");
}
