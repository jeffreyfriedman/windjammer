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

/// Refused as an undeclared std path, naming the item std does not declare.
fn assert_refused_naming(name: &str, what: &str, o: &Output, d: &Scratch, item: &str) {
    assert_refused(name, what, o, d);
    let t = text(o);
    assert!(t.contains(&format!("declares no `{item}`")), "{name} {what}: refused for another reason: {t}");
}

fn refused_everywhere(name: &str, main: &str, item: &str) {
    refused_everywhere_with(name, main, &[], item);
}

/// `net`, `time` and `async` have a function table and declare their types in `std_modules::TYPES`: an uppercase name they do
/// not declare is refused like a lowercase one (the lookup does not read the case).
#[test]
fn undeclared_names_in_modules_without_item_tables_are_refused() {
    let cases = [
        ("net_type", "    let s = std::net::Backdoor::open(\"outside.txt\")\n", "Backdoor"),
        ("time_type", "    let c = std::time::Clock::now()\n", "Clock"),
        ("async_type", "    let e = std::async::Executor::new()\n", "Executor"),
    ];
    for (name, body, item) in cases {
        refused_everywhere(name, &main_with(body), item);
    }
}

/// The effect row `Instant::now` is the row of `std::time::Instant`; the same type written under another module is not it.
#[test]
fn a_type_row_does_not_open_the_type_under_another_module() {
    let cases = [
        ("clock_under_fs", "    let t = std::fs::Instant::now()\n", "Instant"),
        ("socket_under_process", "    let s = std::process::TcpStream::connect(\"127.0.0.1:1\")\n", "TcpStream"),
    ];
    for (name, body, item) in cases {
        refused_everywhere(name, &main_with(body), item);
    }
}

/// A module bound by a group import, a glob of the std root or an aliased std root is the module: a path through it is
/// judged as `std::<module>::..` is.
#[test]
fn undeclared_std_paths_through_group_glob_and_root_alias_imports_are_refused() {
    let cases = [
        ("group_import_module", "use std::{fs, io}\n\nfn main() {\n    let f = fs::File::open(\"outside.txt\")\n}\n"),
        ("glob_of_std_root", "use std::*\n\nfn main() {\n    let f = fs::File::open(\"outside.txt\")\n}\n"),
        ("aliased_std_root", "use std as x\n\nfn main() {\n    let f = x::fs::File::open(\"outside.txt\")\n}\n"),
        ("module_through_aliased_root", "use std as x\nuse x::fs\n\nfn main() {\n    let f = fs::File::open(\"outside.txt\")\n}\n"),
        ("local_group_import", "fn main() {\n    use std::{fs, io}\n    let f = fs::File::open(\"outside.txt\")\n}\n"),
    ];
    for (name, main) in cases {
        refused_everywhere(name, main, "File");
    }
}

/// `refused_everywhere` for a program of several files (`(name, text)`, beside `main.wj`).
fn refused_everywhere_with(name: &str, main: &str, files: &[(&str, &str)], item: &str) {
    let d = project(main);
    for (file, text) in files {
        std::fs::write(d.join(file), text).unwrap();
    }
    let o = wj(&d, &["check", "main.wj"]);
    assert_refused_naming(name, "check", &o, &d, item);
    let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
    assert_refused_naming(name, "interpreted", &o, &d, item);
    let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
    // the build gate reports a count; what it must show is the refusal and that nothing ran or was generated
    assert_refused(name, "compiled build", &o, &d);
    assert!(!d.join("out/src/main.rs").exists() && !d.join("out/main.rs").exists(), "{name}: Rust was generated");
}

/// A std module re-exported by a program module (`pub use std::fs` in a `mod`, in the same file or in another file of the
/// program) is the std module: a path through the re-export is resolved through the module scopes and judged.
#[test]
fn a_std_module_re_exported_by_a_program_module_is_judged() {
    refused_everywhere_with(
        "in_file_reexport",
        "mod shim {\n    pub use std::fs\n}\n\nfn main() {\n    let f = shim::fs::File::open(\"outside.txt\")\n}\n",
        &[],
        "File",
    );
    refused_everywhere_with(
        "cross_file_reexport",
        "mod util\n\nfn main() {\n    let f = util::fs::File::open(\"outside.txt\")\n}\n",
        &[("util.wj", "pub use std::fs\n")],
        "File",
    );
    refused_everywhere_with(
        "cross_file_reexport_imported",
        "mod util\nuse util::fs\n\nfn main() {\n    let f = fs::OpenOptions::new().open(\"outside.txt\")\n}\n",
        &[("util.wj", "pub use std::fs\n")],
        "OpenOptions",
    );
}

/// A `mod fs` declared inside another module shadows the std glob only in the module that declares it: elsewhere `fs` is
/// still `std::fs` and its paths are judged; inside, `fs::helper` is the program's own function.
#[test]
fn a_nested_module_shadows_a_std_glob_only_in_its_own_scope() {
    let inner = "mod inner {\n    mod fs {\n        pub fn helper() -> int { 1 }\n    }\n\n    pub fn one() -> int {\n        fs::helper()\n    }\n}\n\n";
    refused_everywhere_with(
        "nested_mod_elsewhere",
        &format!("use std::*\n\n{inner}fn main() {{\n    let f = fs::File::open(\"outside.txt\")\n}}\n"),
        &[],
        "File",
    );
    let main = format!("use std::*\n\n{inner}fn main() {{\n    println(\"${{inner::one()}}\")\n}}\n");
    let diags = check_sources(Path::new("."), &[("main.wj".to_string(), main)]);
    let refused: Vec<_> = diags.iter().filter(|d| d.code == "WJ0006").map(|d| d.message.clone()).collect();
    assert!(refused.is_empty(), "the module's own `fs` refused as std: {refused:?}");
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
