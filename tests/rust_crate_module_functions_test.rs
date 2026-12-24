//! `vs::deep::low(..)`, a function in a public module of a Rust crate. The crate's signature surface (ADR-0026) held only the
//! functions of the crate root, so such a call was refused by both engines (`deps.rust_crate`, WJ0098).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A program `app` beside the crate `vs` with the modules `deep`, `deep::er` and `flat`.
fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "vs/Cargo.toml", "[package]\nname = \"vs\"\nversion = \"0.3.0\"\nedition = \"2021\"\n");
    write(root, "vs/src/lib.rs", "pub mod deep;\npub mod flat { pub fn twice(n: i64) -> i64 { n * 2 } pub fn any<T: Clone>(t: T) -> T { t } }\npub fn shout(s: &str) -> String { s.to_uppercase() }\n");
    write(
        root,
        "vs/src/deep/mod.rs",
        "pub mod er;\npub fn low(s: &str) -> String { s.to_lowercase() }\npub fn sum(v: &[i64]) -> i64 { v.iter().sum() }\npub fn grow(v: &mut Vec<i64>) { v.push(1) }\npub fn eat(s: String) -> usize { s.len() }\n",
    );
    write(root, "vs/src/deep/er.rs", "pub fn low() -> u32 { 7 }\n");
    write(root, "app/wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nvs = { path = \"../vs\" }\n");
    files.iter().for_each(|(path, text)| write(root, &format!("app/{path}"), text));
    dir
}

fn wj(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(WJ).args(args).current_dir(dir.path().join("app")).output().unwrap()
}

fn both_print(files: &[(&str, &str)], want: &str) {
    let dir = project(files);
    for mode in ["--interpret", "--compiled"] {
        let o = wj(&dir, &["run", mode, "--allow", "ffi=vs", "src/main.wj"]);
        assert!(o.status.success(), "{mode} failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        // a compiled run also reports the modules it generated
        let out: String = String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with('✓')).map(|l| format!("{l}\n")).collect();
        assert_eq!(out, want, "{mode}");
    }
}

/// Text lent and given away, a list read and changed, through each way to write the module.
fn program(import: &str, deep: &str) -> String {
    format!(
        r#"{import}
fn main() {{
    let w = "Hey"
    println("${{{deep}low(w)}} ${{w}} ${{{deep}er::low()}}")
    let mut v: Vec<int> = [1, 2]
    {deep}grow(v)
    println("${{{deep}sum(v)}} ${{v.len()}} ${{{deep}eat(w)}}")
}}
"#
    )
}

#[test]
fn a_function_of_a_module_by_its_whole_path() {
    both_print(&[("src/main.wj", &program("use vs", "vs::deep::"))], "hey Hey 7\n4 3 3\n");
    both_print(&[("src/main.wj", "use vs\nfn main() { println(\"${vs::flat::twice(4)} ${vs::shout(\"a\")}\") }\n")], "8 A\n");
}

#[test]
fn a_function_through_the_imported_module() {
    both_print(&[("src/main.wj", &program("use vs::deep", "deep::"))], "hey Hey 7\n4 3 3\n");
    both_print(&[("src/main.wj", &program("use vs::deep as d", "d::"))], "hey Hey 7\n4 3 3\n");
}

#[test]
fn a_function_imported_by_name() {
    let main = "use vs::shout as loud\nuse vs::deep::low\nuse vs::deep::er::low as seven\nfn main() { println(\"${low(\"Hey\")} ${seven()} ${loud(\"a\")}\") }\n";
    both_print(&[("src/main.wj", main)], "hey 7 A\n");
}

/// Compiled only: the interpreter refuses every glob of a crate before it runs.
#[test]
fn a_function_brought_in_by_the_glob_of_its_module() {
    let dir = project(&[("src/main.wj", &program("use vs::deep::*", ""))]);
    let o = wj(&dir, &["run", "--compiled", "--allow", "ffi=vs", "src/main.wj"]);
    assert!(String::from_utf8_lossy(&o.stdout).ends_with("hey Hey 7\n4 3 3\n"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn the_programs_own_module_of_that_name_is_another() {
    let main = "mod deep\nuse vs\nfn main() { let w = \"Hey\" println(\"${deep::low(4)} ${vs::deep::low(w)} ${w}\") }\n";
    both_print(&[("src/deep.wj", "pub fn low(n: int) -> int { n - 1 }\n"), ("src/main.wj", main)], "3 hey Hey\n");
}

#[test]
fn an_undeclared_or_skipped_function_is_named_with_its_module() {
    let dir = project(&[("src/main.wj", "use vs\nfn main() { println(\"${vs::deep::lwo(\"a\")} ${vs::flat::any(3)} ${vs::deep::low()}\") }\n")]);
    assert!(wj(&dir, &["rust-surface", "vs"]).status.success());
    let o = wj(&dir, &["check", "src/main.wj"]);
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success(), "{text}");
    for want in [
        "error[WJ0050]: function `vs::deep::lwo` is not declared",
        "a function with a similar name is declared: `vs::deep::low`",
        "error[WJ0050]: function `vs::flat::any` is not declared",
        "generic over `T: Clone`",
        "add `pub mod flat { pub fn any(..) }`",
        "error[WJ0013]: function `vs::deep::low` takes 1 argument but 0 were supplied",
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
}
