//! A `std::` path names only what std declares, in every engine: a path std does not declare is refused (WJ0006) by
//! `wj check`, before the interpreter runs anything and before a compiled build generates anything. Std's declared
//! surface is what the effect analysis and the `[capabilities]` grant cover, so nothing written in a program reaches
//! the OS past them. Declared paths keep routing through the grant. Same code on every OS.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::{Command, Output};
use windjammer::check::check_sources;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const CAPS: &str = "[capabilities]\nfs.read = [\"data/**\"]\n";

/// The four undeclared paths: each would open, create or run something the grant does not allow.
const UNDECLARED: &[(&str, &str)] = &[
    ("file_open", "    let f = std::fs::File::open(\"outside.txt\")\n"),
    ("file_create", "    let f = std::fs::File::create(\"made.txt\")\n"),
    ("open_options", "    let f = std::fs::OpenOptions::new().write(true).create(true).open(\"made.txt\")\n"),
    ("command_new", "    let s = std::process::Command::new(\"touch\").arg(\"made.txt\").status()\n"),
];

fn project(main: &str) -> Scratch {
    let d = Scratch::new("std-path-caps");
    std::fs::write(d.join("wj.toml"), format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n{CAPS}")).unwrap();
    std::fs::create_dir_all(d.join("data")).unwrap();
    std::fs::write(d.join("data/in.txt"), "inside").unwrap();
    std::fs::write(d.join("outside.txt"), "outside").unwrap();
    std::fs::write(d.join("main.wj"), main).unwrap();
    d
}

fn wj(d: &Scratch, args: &[&str]) -> Output {
    Command::new(WJ)
        .args(args)
        .current_dir(&**d)
        .env_remove("WJ_AGENT")
        .env_remove("WJ_ERROR_FORMAT")
        .env_remove("WJ_PROGRESS")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn main_with(body: &str) -> String {
    format!("fn main() {{\n{body}    println(\"ran\")\n}}\n")
}

fn assert_refused(name: &str, what: &str, o: &Output, d: &Scratch) {
    let t = text(o);
    assert_ne!(o.status.code(), Some(0), "{name} {what}: accepted: {t}");
    assert!(t.contains("WJ0006"), "{name} {what}: not refused as undeclared: {t}");
    assert!(!t.contains("\nran"), "{name} {what}: the program ran: {t}");
    assert!(!d.join("made.txt").exists(), "{name} {what}: the call reached the file system");
}

#[test]
fn undeclared_std_paths_are_refused_by_check() {
    for (name, body) in UNDECLARED {
        let d = project(&main_with(body));
        let o = wj(&d, &["check", "main.wj"]);
        assert_refused(name, "check", &o, &d);
    }
}

#[test]
fn undeclared_std_paths_are_refused_interpreted() {
    for (name, body) in UNDECLARED {
        let d = project(&main_with(body));
        let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
        assert_refused(name, "interpreted", &o, &d);
    }
}

#[test]
fn undeclared_std_paths_are_refused_compiled() {
    for (name, body) in UNDECLARED {
        let d = project(&main_with(body));
        let o = wj(&d, &["run", "--compiled", "--no-lint", "main.wj"]);
        assert_refused(name, "compiled run", &o, &d);
        // the build itself stops before generating any Rust
        let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
        assert_refused(name, "compiled build", &o, &d);
        assert!(!d.join("out/src/main.rs").exists() && !d.join("out/main.rs").exists(), "{name}: Rust was generated");
    }
}

#[test]
fn undeclared_std_paths_through_imports_are_refused() {
    let cases = [
        ("type_import", "use std::fs::File\n\nfn main() {\n    let f = File::open(\"outside.txt\")\n}\n"),
        ("group_import", "use std::process::{Command, exit}\n\nfn main() {\n    let s = Command::new(\"true\").status()\n}\n"),
        ("module_alias", "use std::os::unix as u\n\nfn main() {\n    let r = u::fs::symlink(\"outside.txt\", \"made.txt\")\n}\n"),
        ("local_module_import", "fn main() {\n    use std::fs\n    let f = fs::OpenOptions::new().open(\"outside.txt\")\n}\n"),
        ("glob_import", "use std::io::*\n\nfn main() {\n    println(\"x\")\n}\n"),
    ];
    for (name, main) in cases {
        let d = project(main);
        let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
        assert_refused(name, "compiled build", &o, &d);
        let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
        assert_refused(name, "interpreted", &o, &d);
    }
}

#[test]
fn declared_std_paths_still_route_through_the_grant() {
    // inside the grant: accepted
    let d = project(&main_with("    let s = std::fs::read_to_string(\"data/in.txt\").unwrap_or(\"\")\n    println(\"${s}\")\n"));
    let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
    assert_eq!(o.status.code(), Some(0), "declared path inside the grant: {}", text(&o));
    assert!(text(&o).contains("inside"), "{}", text(&o));
    let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
    assert_eq!(o.status.code(), Some(0), "declared path inside the grant, compiled build: {}", text(&o));
    // outside the grant: refused by the grant, not by the surface check
    for (what, body) in [
        ("read outside", "    let s = std::fs::read_to_string(\"outside.txt\").unwrap_or(\"\")\n"),
        ("process", "    let s = std::process::run(\"true\")\n"),
    ] {
        let d = project(&main_with(body));
        let o = wj(&d, &["check", "main.wj"]);
        let t = text(&o);
        assert_ne!(o.status.code(), Some(0), "{what}: accepted: {t}");
        assert!(!t.contains("WJ0006"), "{what}: a declared path refused as undeclared: {t}");
        assert!(t.contains("WJ0040") || t.contains("WJ0041"), "{what}: not checked against the grant: {t}");
    }
}

#[test]
fn authority_free_rust_paths_stay_reachable() {
    let main = "fn main() {\n    let m = std::cmp::max(1, 2)\n    let v: Vec<i64> = std::vec::Vec::new()\n    std::thread::sleep(std::time::Duration::from_millis(1))\n    println(\"${m} ${v.len()}\")\n}\n";
    let diags = check_sources(Path::new("."), &[("main.wj".to_string(), main.to_string())]);
    let refused: Vec<_> = diags.iter().filter(|d| d.code == "WJ0006").map(|d| d.message.clone()).collect();
    assert!(refused.is_empty(), "authority-free paths refused: {refused:?}");
}

#[test]
fn a_tainted_program_name_reaches_the_command_constructor() {
    let main = "use std::io\n\nfn main() {\n    let prog = io::read_line().unwrap_or(\"\")\n    let s = std::process::Command::new(prog).status()\n}\n";
    let diags = check_sources(Path::new("."), &[("main.wj".to_string(), main.to_string())]);
    let lines: Vec<usize> = diags.iter().filter(|d| d.code == "WJ0173").filter_map(|d| d.primary_span.as_ref().map(|s| s.line_start)).collect();
    assert_eq!(lines, vec![5], "the program name read from stdin is a command: {:?}", diags.iter().map(|d| format!("{} {}", d.code, d.message)).collect::<Vec<_>>());
    // a literal program name is not a finding
    let main = "fn main() {\n    let s = std::process::Command::new(\"true\").status()\n}\n";
    let diags = check_sources(Path::new("."), &[("main.wj".to_string(), main.to_string())]);
    assert!(diags.iter().all(|d| d.code != "WJ0173"), "a literal program name flagged");
}
