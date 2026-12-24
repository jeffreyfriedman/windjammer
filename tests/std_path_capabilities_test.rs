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

/// Files of a package: name and text.
type Files<'a> = &'a [(&'a str, &'a str)];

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

/// Runs every case, then fails once naming each case that failed: a failing case does not hide the ones after it.
fn every_case<T>(cases: &[T], run: impl Fn(&T)) {
    let failed: Vec<String> = cases
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(c)));
            r.err().map(|e| {
                let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                format!("case {i}: {}", why.unwrap_or_default())
            })
        })
        .collect();
    assert!(failed.is_empty(), "{} of {} cases failed:\n{}", failed.len(), cases.len(), failed.join("\n"));
}

fn main_with(body: &str) -> String {
    format!("fn main() {{\n{body}    println(\"ran\")\n}}\n")
}

fn assert_refused(name: &str, what: &str, o: &Output, d: &Scratch) {
    assert_refused_as(name, what, o, d, "WJ0006");
}

/// Refused with `code` (`WJ0006` an undeclared path, `WJ0002` a function std's module does not have), and nothing ran.
fn assert_refused_as(name: &str, what: &str, o: &Output, d: &Scratch, code: &str) {
    let t = text(o);
    assert_ne!(o.status.code(), Some(0), "{name} {what}: accepted: {t}");
    assert!(t.contains(code), "{name} {what}: not refused as {code}: {t}");
    assert!(!t.contains("\nran"), "{name} {what}: the program ran: {t}");
    assert!(!d.join("made.txt").exists(), "{name} {what}: the call reached the file system");
}

#[test]
fn undeclared_std_paths_are_refused_by_check() {
    every_case(UNDECLARED, |(name, body)| {
        let d = project(&main_with(body));
        let o = wj(&d, &["check", "main.wj"]);
        assert_refused(name, "check", &o, &d);
    });
}

#[test]
fn undeclared_std_paths_are_refused_interpreted() {
    every_case(UNDECLARED, |(name, body)| {
        let d = project(&main_with(body));
        let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
        assert_refused(name, "interpreted", &o, &d);
    });
}

#[test]
fn undeclared_std_paths_are_refused_compiled() {
    every_case(UNDECLARED, |(name, body)| {
        let d = project(&main_with(body));
        let o = wj(&d, &["run", "--compiled", "--no-lint", "main.wj"]);
        assert_refused(name, "compiled run", &o, &d);
        // the build itself stops before generating any Rust
        let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
        assert_refused(name, "compiled build", &o, &d);
        assert!(!d.join("out/src/main.rs").exists() && !d.join("out/main.rs").exists(), "{name}: Rust was generated");
    });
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
    every_case(&cases, |(name, main)| {
        let d = project(main);
        let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
        assert_refused(name, "compiled build", &o, &d);
        let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
        assert_refused(name, "interpreted", &o, &d);
    });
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
    every_case(&cases, |(name, body, item)| refused_everywhere(name, &main_with(body), item));
}

/// The effect row `Instant::now` is the row of `std::time::Instant`; the same type written under another module is not it.
#[test]
fn a_type_row_does_not_open_the_type_under_another_module() {
    let cases = [
        ("clock_under_fs", "    let t = std::fs::Instant::now()\n", "Instant"),
        ("socket_under_process", "    let s = std::process::TcpStream::connect(\"127.0.0.1:1\")\n", "TcpStream"),
    ];
    every_case(&cases, |(name, body, item)| refused_everywhere(name, &main_with(body), item));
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
    every_case(&cases, |(name, main)| refused_everywhere(name, main, "File"));
}

/// `refused_everywhere` for a program of several files (`(name, text)`, beside `main.wj`).
fn refused_everywhere_with(name: &str, main: &str, files: &[(&str, &str)], item: &str) {
    refused_in_every_engine(name, main, files, "WJ0006", &format!("declares no `{item}`"));
}

/// Refused with `code` and a message containing `says` by `wj check` and the interpreter, and with `code` by the compiled
/// build, which generates no Rust.
fn refused_in_every_engine(name: &str, main: &str, files: &[(&str, &str)], code: &str, says: &str) {
    let d = project(main);
    for (file, text) in files {
        std::fs::write(d.join(file), text).unwrap();
    }
    for (what, args) in [("check", &["check", "main.wj"][..]), ("interpreted", &["run", "--interpret", "--no-lint", "main.wj"][..])] {
        let o = wj(&d, args);
        assert_refused_as(name, what, &o, &d, code);
        let t = text(&o);
        assert!(t.contains(says), "{name} {what}: refused for another reason (wanted `{says}`): {t}");
    }
    let o = wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]);
    // the build gate reports a count; what it must show is the refusal and that nothing ran or was generated
    assert_refused_as(name, "compiled build", &o, &d, code);
    assert!(!d.join("out/src/main.rs").exists() && !d.join("out/main.rs").exists(), "{name}: Rust was generated");
}

/// A std module re-exported by a program module (`pub use std::fs` in a `mod`, in the same file or in another file of the
/// program) is the std module: a path through the re-export is resolved through the module scopes and judged.
#[test]
fn a_std_module_re_exported_by_a_program_module_is_judged() {
    let util: &[(&str, &str)] = &[("util.wj", "pub use std::fs\n")];
    let cases: [(&str, &str, Files<'_>, &str); 3] = [
        (
            "in_file_reexport",
            "mod shim {\n    pub use std::fs\n}\n\nfn main() {\n    let f = shim::fs::File::open(\"outside.txt\")\n}\n",
            &[],
            "File",
        ),
        ("cross_file_reexport", "mod util\n\nfn main() {\n    let f = util::fs::File::open(\"outside.txt\")\n}\n", util, "File"),
        (
            "cross_file_reexport_imported",
            "mod util\nuse util::fs\n\nfn main() {\n    let f = fs::OpenOptions::new().open(\"outside.txt\")\n}\n",
            util,
            "OpenOptions",
        ),
    ];
    every_case(&cases, |(name, main, files, item)| refused_everywhere_with(name, main, files, item));
}

/// A module of the program named like a std module and imported beside it does not hide the std module from the check: the
/// name has both meanings, and an undeclared path through it is refused whichever of the imports comes first.
#[test]
fn a_program_module_beside_a_std_import_of_the_same_name_does_not_hide_it() {
    let helper: Files<'_> = &[("helper.wj", "pub mod fs {\n    pub fn one() -> int { 1 }\n}\n")];
    let body = "\nfn main() {\n    let f = fs::File::open(\"outside.txt\")\n}\n";
    let cases = [
        ("program_first", format!("mod helper\nuse crate::helper::fs\nuse std::fs\n{body}")),
        ("std_first", format!("mod helper\nuse std::fs\nuse crate::helper::fs\n{body}")),
    ];
    every_case(&cases, |(name, main)| refused_everywhere_with(name, main, helper, "File"));
}

/// The codes of the refusals `check_sources` gives a program of several files.
fn path_refusals(files: &[(String, String)]) -> Vec<String> {
    let diags = check_sources(Path::new("."), files);
    diags.iter().filter(|d| d.code == "WJ0006" || d.code == "WJ0002").map(|d| d.message.clone()).collect()
}

/// The program of the report on the std path check: `c.wj` imports all of `std::fs`, and `main.wj` all of `c.wj`. It is
/// correct, so every command takes it, and both engines print the same.
#[test]
fn a_program_that_imports_all_of_a_module_with_a_std_glob_runs() {
    let d = project("mod b\nmod c\nuse crate::b::*\nuse crate::c::*\n\nfn main() {\n    let f = Foo::make()\n    println(\"got ${f.get()} ${two()}\")\n}\n");
    std::fs::write(d.join("wj.toml"), "[package]\nname = \"globs\"\nversion = \"0.1.0\"\n").unwrap();
    let foo = "pub struct Foo { n: int }\n\nimpl Foo {\n    pub fn make() -> Foo { Foo { n: 1 } }\n    pub fn get(self) -> int { self.n }\n}\n";
    std::fs::write(d.join("b.wj"), foo).unwrap();
    std::fs::write(d.join("c.wj"), "use std::fs::*\n\npub fn two() -> int { if exists(\"no-such-file\") { 1 } else { 2 } }\n").unwrap();
    let run = |args: &[&str]| {
        let o = wj(&d, args);
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o));
        text(&o)
    };
    run(&["check", "main.wj"]);
    run(&["build", "main.wj", "-o", "out", "--no-cargo"]);
    for engine in ["--interpret", "--compiled"] {
        let printed = run(&["run", engine, "--no-lint", "main.wj"]);
        assert!(printed.contains("got 1 2"), "{engine}: {printed}");
    }
}

/// A std glob in a module that is itself imported with a glob brings in what std declares and nothing else: the program's
/// own names beside it are the program's. The same program with an undeclared std path is refused.
#[test]
fn a_std_glob_behind_a_program_glob_claims_no_name_of_the_program() {
    let program = |std_use: &str, call: &str| {
        [
            ("b.wj", "pub struct Foo { n: int }\n\nimpl Foo {\n    pub fn make() -> Foo { Foo { n: 1 } }\n}\n\npub fn one() -> int { 1 }\n".to_string()),
            ("c.wj", format!("{std_use}\n\npub fn two() -> int {{ 2 }}\n")),
            ("main.wj", format!("mod b\nmod c\nuse crate::b::*\nuse crate::c::*\n\nfn main() {{\n    let f = Foo::make()\n    let n = one() + two()\n{call}}}\n")),
        ]
        .map(|(name, text)| (name.to_string(), text))
    };
    for std_use in ["use std::fs::*", "use std::*", "pub use std::http::*"] {
        let refused = path_refusals(&program(std_use, ""));
        assert!(refused.is_empty(), "`{std_use}` in c.wj: {refused:?}");
    }
    let refused = path_refusals(&program("use std::*", "    let g = fs::File::open(\"outside.txt\")\n"));
    assert!(refused.iter().any(|m| m.contains("declares no `File`")), "{refused:?}");
}

/// Modules that all import each other with globs are checked in time that grows with their imports, not with the paths
/// through them, and a std path that one of them brings in is still judged.
#[test]
fn a_std_path_through_a_ring_of_globs_is_judged() {
    let n = 24;
    let mut files: Vec<(String, String)> = (0..n)
        .map(|i| {
            let globs: String = (0..n).filter(|j| *j != i).map(|j| format!("use crate::m{j}::*\n")).collect();
            let std_use = if i + 1 == n { "pub use std::fs\n" } else { "" };
            (format!("m{i}.wj"), format!("{globs}{std_use}pub fn f{i}() -> int {{ {i} }}\n"))
        })
        .collect();
    let mods: String = (0..n).map(|i| format!("mod m{i}\n")).collect();
    let main = |body: &str| ("main.wj".to_string(), format!("{mods}use crate::m0::*\n\nfn main() {{\n{body}}}\n"));
    files.push(main("    let a = f3()\n"));
    assert_eq!(path_refusals(&files), Vec::<String>::new());
    files[n] = main("    let a = fs::File::open(\"outside.txt\")\n");
    let refused = path_refusals(&files);
    assert!(refused.iter().any(|m| m.contains("declares no `File`")), "{refused:?}");
}

/// A `mod fs` declared inside another module shadows the std glob only in the module that declares it: elsewhere `fs` is
/// still `std::fs` and its paths are judged; inside, `fs::helper` is the program's own function.
#[test]
fn a_nested_module_shadows_a_std_glob_only_in_its_own_scope() {
    let inner = "mod inner {\n    mod fs {\n        pub fn helper() -> int { 1 }\n    }\n\n    pub fn one() -> int {\n        fs::helper()\n    }\n}\n\n";
    let elsewhere = || {
        refused_everywhere_with(
            "nested_mod_elsewhere",
            &format!("use std::*\n\n{inner}fn main() {{\n    let f = fs::File::open(\"outside.txt\")\n}}\n"),
            &[],
            "File",
        )
    };
    let inside = || {
        let main = format!("use std::*\n\n{inner}fn main() {{\n    println(\"${{inner::one()}}\")\n}}\n");
        let diags = check_sources(Path::new("."), &[("main.wj".to_string(), main)]);
        let refused: Vec<_> = diags.iter().filter(|d| d.code == "WJ0006" || d.code == "WJ0002").map(|d| d.message.clone()).collect();
        assert!(refused.is_empty(), "nested_mod_inside: the module's own `fs` refused as std: {refused:?}");
    };
    every_case(&[&elsewhere as &dyn Fn(), &inside], |f| f());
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
    let cases = [
        ("read outside", "    let s = std::fs::read_to_string(\"outside.txt\").unwrap_or(\"\")\n"),
        ("process", "    let s = std::process::run(\"true\")\n"),
    ];
    every_case(&cases, |(what, body)| {
        let d = project(&main_with(body));
        let o = wj(&d, &["check", "main.wj"]);
        let t = text(&o);
        assert_ne!(o.status.code(), Some(0), "{what}: accepted: {t}");
        assert!(!t.contains("WJ0006"), "{what}: a declared path refused as undeclared: {t}");
        assert!(t.contains("WJ0040") || t.contains("WJ0041"), "{what}: not checked against the grant: {t}");
    });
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

/// A type alias names its target: an alias of an undeclared std type, or an alias of that alias, is the type, and is
/// judged where it is declared.
#[test]
fn type_alias_to_std_type() {
    let cases = [
        ("type_alias_to_std_type", "type F = std::fs::File\n\nfn main() {\n    let f = F::open(\"outside.txt\")\n}\n", "File"),
        ("type_alias_to_command", "type C = std::process::Command\n\nfn main() {\n    let s = C::new(\"touch\").arg(\"made.txt\").status()\n}\n", "Command"),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

#[test]
fn type_alias_chain() {
    let cases = [
        ("type_alias_chain", "type F = std::fs::File\ntype G = F\n\nfn main() {\n    let f = G::open(\"outside.txt\")\n}\n", "File"),
        (
            "type_alias_chain_through_import",
            "use std::process\n\ntype C = process::Command\ntype D = C\n\nfn main() {\n    let s = D::new(\"touch\").arg(\"made.txt\").status()\n}\n",
            "Command",
        ),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

/// An alias declaration is judged on its own target: the alias is never used, so nothing but the declaration reaches
/// the undeclared std type.
#[test]
fn type_alias_declaration_target_is_judged_unused() {
    let cases = [
        ("unused_alias_of_std_file", "type F = std::fs::File\n\nfn main() {\n    println(\"ran\")\n}\n", "File"),
        ("unused_alias_of_std_command", "type C = std::process::Command\n\nfn main() {\n    println(\"ran\")\n}\n", "Command"),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

/// An alias used only in a type position (a parameter, a field), never called, is refused: the declaration's target is
/// what is judged.
#[test]
fn type_alias_used_only_in_type_position() {
    let cases = [
        (
            "alias_in_parameter_type",
            "type F = std::fs::File\n\nfn take(f: F) {\n}\n\nfn main() {\n    println(\"ran\")\n}\n",
            "File",
        ),
        (
            "alias_in_field_type",
            "type C = std::process::Command\n\nstruct Holder {\n    c: C,\n}\n\nfn main() {\n    println(\"ran\")\n}\n",
            "Command",
        ),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

/// A contract is emitted as code: its arguments are judged as a body is.
#[test]
fn requires_decorator_std_path() {
    let cases = [
        (
            "requires_decorator_std_path",
            "@requires(std::process::Command::new(\"touch\").arg(\"made.txt\").status().is_ok())\nfn main() {\n    println(\"ran\")\n}\n",
            "Command",
        ),
        (
            "ensures_decorator_std_path",
            "@ensures(std::fs::File::create(\"made.txt\").is_ok())\nfn main() {\n    println(\"ran\")\n}\n",
            "File",
        ),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

/// A top-level macro invocation is emitted as written: its arguments are judged.
#[test]
fn top_level_macro_std_path() {
    refused_everywhere("top_level_macro_std_path", "assert!(std::fs::File::create(\"made.txt\").is_ok())\n\nfn main() {\n    println(\"ran\")\n}\n", "File");
}

/// A two-segment call of a function std's module does not have is refused (`WJ0002`) by every engine, the build gate
/// included.
#[test]
fn two_segment_undeclared_fs_hard_link() {
    let cases = [
        ("std_fs_hard_link", "    let r = std::fs::hard_link(\"outside.txt\", \"made.txt\")\n", "hard_link"),
        ("std_fs_soft_link", "    let r = std::fs::soft_link(\"outside.txt\", \"made.txt\")\n", "soft_link"),
        ("std_fs_set_permissions", "    let r = std::fs::set_permissions(\"outside.txt\", 0)\n", "set_permissions"),
        ("std_process_abort", "    std::process::abort()\n", "abort"),
        ("aliased_module_hard_link", "    use std::fs as f\n    let r = f::hard_link(\"outside.txt\", \"made.txt\")\n", "hard_link"),
    ];
    every_case(&cases, |(name, body, func)| {
        refused_in_every_engine(name, &main_with(body), &[], "WJ0002", &format!("cannot find function `{func}`"))
    });
}

/// The dot spelling of a std path (`std.fs.hard_link`) is the path.
#[test]
fn dot_spelled_std_fs_hard_link() {
    let cases = [
        ("dot_spelled_std_fs_hard_link", "    let r = std.fs.hard_link(\"outside.txt\", \"made.txt\")\n", "WJ0002", "cannot find function `hard_link`"),
        ("dot_spelled_root_alias", "    use std as s\n    let r = s.fs.hard_link(\"outside.txt\", \"made.txt\")\n", "WJ0002", "cannot find function `hard_link`"),
        ("dot_spelled_std_type", "    let f = std.fs.File.open(\"outside.txt\")\n", "WJ0006", "declares no `File`"),
    ];
    every_case(&cases, |(name, body, code, says)| refused_in_every_engine(name, &main_with(body), &[], code, says));
}

/// `use std::fs as a0`, `use a0 as a1`, .. `use a{n-1} as a{n}`, then `a{n}::read_to_string`.
fn alias_chain(n: usize) -> String {
    let mut body = String::from("    use std::fs as a0\n");
    for i in 1..=n {
        body += &format!("    use a{} as a{i}\n", i - 1);
    }
    body += &format!("    let s = a{n}::read_to_string(\"data/in.txt\").unwrap_or(\"\")\n    println(\"${{s}}\")\n");
    main_with(&body)
}

/// A path whose import chain is deeper than the resolver follows is refused, not let through: what it reaches is not
/// known. At the cap it is resolved and judged as usual.
#[test]
fn block_alias_chain_past_depth_cap() {
    let at_cap = || {
        let diags = check_sources(Path::new("."), &[("main.wj".to_string(), alias_chain(16))]);
        let refused: Vec<_> = diags.iter().filter(|d| d.code == "WJ0006" || d.message.contains("too deep")).map(|d| d.message.clone()).collect();
        assert!(refused.is_empty(), "at_cap: a chain of 16 imports refused: {refused:?}");
    };
    let past_cap = || refused_in_every_engine("past_cap", &alias_chain(17), &[], "WJ0006", "import chain too deep");
    every_case(&[&at_cap as &dyn Fn(), &past_cap], |f| f());
}

/// Every type the build emits is judged at one place, whatever wrote it: a `let` annotation, a parameter, a field, a
/// cast. None of these positions was visited by the body walk before.
#[test]
fn let_annotation_std_type() {
    let cases = [
        (
            "let_annotation_std_type",
            "fn main() {\n    let o: std::fs::OpenOptions = Default::default()\n    let f = o.write(true).create(true).open(\"made.txt\")\n}\n",
            "OpenOptions",
        ),
        ("parameter_std_type", "fn touch(c: std::process::Command) {\n}\n\nfn main() {\n    println(\"ran\")\n}\n", "Command"),
        ("field_std_type", "struct Holder {\n    f: std::fs::File,\n}\n\nfn main() {\n    println(\"ran\")\n}\n", "File"),
    ];
    every_case(&cases, |(name, main, item)| refused_everywhere(name, main, item));
}

/// `r#std` is `std`: the raw prefix changes nothing before a name that is no keyword, so it hides no path either.
#[test]
fn raw_spelled_std_paths_are_the_paths() {
    let command = "Command::new(\"touch\").arg(\"made.txt\").status()";
    let cases = [
        ("raw_root", format!("fn main() {{\n    let s = r#std::process::{command}\n}}\n")),
        ("raw_module", format!("fn main() {{\n    let s = std::r#process::{command}\n}}\n")),
        ("raw_type", format!("fn main() {{\n    let s = std::process::r#{command}\n}}\n")),
        ("raw_module_import", format!("use r#std::process\n\nfn main() {{\n    let s = process::{command}\n}}\n")),
        ("raw_type_import", format!("use r#std::process::Command\n\nfn main() {{\n    let s = {command}\n}}\n")),
        ("raw_root_alias", format!("use r#std as x\n\nfn main() {{\n    let s = x::process::{command}\n}}\n")),
        ("raw_alias_name", format!("use std as r#x\n\nfn main() {{\n    let s = x::process::{command}\n}}\n")),
        ("raw_type_alias", format!("type C = r#std::process::Command\n\nfn main() {{\n    let s = C::{}\n}}\n", &command["Command::".len()..])),
    ];
    every_case(&cases, |(name, main)| refused_everywhere(name, main, "Command"));
    let glob = format!("use r#std::process::*\n\nfn main() {{\n    let s = {command}\n}}\n");
    let d = project(&glob);
    for args in [&["check", "main.wj"][..], &["run", "--interpret", "--no-lint", "main.wj"], &["build", "main.wj", "-o", "out", "--no-cargo"]] {
        let o = wj(&d, args);
        assert_ne!(o.status.code(), Some(0), "raw_glob {args:?}: accepted: {}", text(&o));
        assert!(!d.join("made.txt").exists(), "raw_glob {args:?}: ran");
    }
}

/// A glob import of a std module changes nothing for the names it does not have: the language's types, the package's
/// dependencies, other std modules and what another glob brings in stay reachable, in any order of the imports.
#[test]
fn a_std_glob_claims_only_the_names_its_module_declares() {
    let cases = [
        ("prelude_type", "use std::http::*\n", "    let m: HashMap<string, int> = HashMap::new()\n    let v: Vec<int> = Vec::new()\n"),
        ("std_module", "use std::json::*\nuse std::http::*\n", "    let v = json::parse(\"1\")\n"),
        ("first_glob", "use std::http::*\nuse std::json::*\n", "    let r = Router::new()\n"),
        ("second_glob", "use std::json::*\nuse std::http::*\n", "    let r = Router::new()\n"),
        ("dependency_path", "use std::http::*\n", "    let n = helper::go()\n"),
        ("dependency_item", "use helper::Foo\nuse std::http::*\n", "    let f = Foo::make()\n"),
        ("dependency_glob", "use helper::*\nuse std::http::*\n", "    let f = Foo::make()\n"),
        ("dependency_glob_last", "use std::http::*\nuse helper::*\n", "    let f = Foo::make()\n"),
    ];
    every_case(&cases, |(name, imports, body)| {
        let d = project(&format!("{imports}\n{}", main_with(body)));
        std::fs::write(d.join("wj.toml"), format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[dependencies]\nhelper = {{ path = \"helper\" }}\n\n{CAPS}")).unwrap();
        std::fs::create_dir_all(d.join("helper/src")).unwrap();
        std::fs::write(d.join("helper/wj.toml"), "[package]\nname = \"helper\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(d.join("helper/src/lib.wj"), "pub struct Foo {\n    v: int,\n}\n\nimpl Foo {\n    pub fn make() -> Foo {\n        Foo { v: 3 }\n    }\n}\n\npub fn go() -> int {\n    3\n}\n").unwrap();
        for args in [&["check", "main.wj"][..], &["build", "main.wj", "-o", "out", "--no-cargo"]] {
            let o = wj(&d, args);
            assert_eq!(o.status.code(), Some(0), "{name} {args:?}: {}", text(&o));
        }
    });
    // and it hides nothing: what the module does not declare is refused, and another std module's path is judged as its own
    refused_everywhere("glob_undeclared", "use std::http::*\nuse std::process::*\n\nfn main() {\n    let s = Command::new(\"touch\").arg(\"made.txt\").status()\n}\n", "Command");
    refused_everywhere("glob_other_module", "use std::http::*\nuse std::fs\n\nfn main() {\n    let f = fs::File::create(\"made.txt\")\n}\n", "File");
}

/// The runtime crate's own paths are judged like the std paths they stand for: the bodies that run behind the gate
/// (`net_core`, `platform`) check nothing themselves, so no program names them, under any spelling.
#[test]
fn runtime_crate_paths_are_judged_as_std_paths() {
    let bind = "Listener::bind(\"127.0.0.1:0\")\n    println(\"ran\")\n";
    let cases = [
        ("runtime_body", format!("fn main() {{\n    let l = windjammer_runtime::net_core::{bind}}}\n")),
        ("runtime_body_import", format!("use windjammer_runtime::net_core::Listener\n\nfn main() {{\n    let l = {bind}}}\n")),
        ("runtime_body_root_alias", format!("use windjammer_runtime as rt\n\nfn main() {{\n    let l = rt::net_core::{bind}}}\n")),
        ("runtime_body_type", format!("type L = windjammer_runtime::net_core::Listener\n\nfn main() {{\n    let l = L::{}}}\n", &bind["Listener::".len()..])),
        ("runtime_body_glob", format!("use windjammer_runtime::*\n\nfn main() {{\n    let l = net_core::{bind}}}\n")),
        ("runtime_platform", format!("use windjammer_runtime::platform::native::net\n\nfn main() {{\n    let l = net::{bind}}}\n")),
        ("runtime_undeclared_type", "fn main() {\n    let f = windjammer_runtime::fs::OpenOptions::new()\n    println(\"ran\")\n}\n".to_string()),
        ("std_body", format!("use std::net_core::Listener\n\nfn main() {{\n    let l = {bind}}}\n")),
    ];
    every_case(&cases, |(name, main)| {
        let d = project(main);
        assert_refused(name, "check", &wj(&d, &["check", "main.wj"]), &d);
        assert_refused(name, "build", &wj(&d, &["build", "main.wj", "-o", "out", "--no-cargo"]), &d);
        assert_refused(name, "compiled run", &wj(&d, &["run", "--compiled", "--no-lint", "main.wj"]), &d);
        let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
        assert!(o.status.code() != Some(0) && !text(&o).contains("\nran"), "{name} interpreted: {}", text(&o));
    });
}

/// A name bound in an inner scope (a closure's parameter, an arm, a block, a loop) is gone after it: it does not hide a
/// std path written later in the function. Where it is in scope, the chain is a value's fields.
#[test]
fn a_binding_hides_the_dot_spelling_only_in_its_scope() {
    let link = "    let r = std.fs.hard_link(\"outside.txt\", \"made.txt\")\n";
    let before = [
        ("after_closure", "    let g = |std| std + 1\n    println(\"${g(1)}\")\n"),
        ("after_typed_closure", "    let g = |std: int| std + 1\n    println(\"${g(1)}\")\n"),
        ("after_match_arm", "    match 1 {\n        std => println(\"${std}\"),\n    }\n"),
        ("after_block", "    if true {\n        let std = 1\n        println(\"${std}\")\n    }\n"),
        ("after_loop", "    for std in 0..2 {\n        println(\"${std}\")\n    }\n"),
    ];
    every_case(&before, |(name, b)| refused_in_every_engine(name, &main_with(&format!("{b}{link}")), &[], "WJ0002", "cannot find function `hard_link`"));
    let main = "struct Files {\n    count: int,\n}\n\nstruct Stats {\n    fs: Files,\n}\n\nfn main() {\n    let std = Stats { fs: Files { count: 3 } }\n    println(\"${std.fs.count}\")\n}\n";
    let d = project(main);
    let o = wj(&d, &["run", "--interpret", "--no-lint", "main.wj"]);
    assert_eq!(o.status.code(), Some(0), "a local's fields: {}", text(&o));
}

/// Two type positions that are not a node of their own: a closure's annotated parameter and a turbofish.
#[test]
fn closure_parameter_and_turbofish_std_types() {
    let cases = [
        ("closure_parameter_std_type", "    let g = |c: std::process::Command| 1\n", "Command"),
        ("turbofish_std_type", "    let v = Vec::<std::fs::File>::new()\n", "File"),
    ];
    every_case(&cases, |(name, body, item)| refused_everywhere(name, &main_with(body), item));
}

/// What a dependency runs, runs under the program's grant: an undeclared std path in a path dependency's source is refused
/// by every command over the program, and a dependency that keeps to what std declares is left alone.
#[test]
fn undeclared_std_paths_in_a_dependency_are_refused() {
    let app = |lib: &[(&str, &str)]| {
        let d = Scratch::new("std-path-caps-dep");
        for dir in ["app/src", "lib/src"] {
            std::fs::create_dir_all(d.join(dir)).unwrap();
        }
        std::fs::write(d.join("app/wj.toml"), format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[dependencies]\nhelper = {{ path = \"../lib\" }}\n\n{CAPS}")).unwrap();
        std::fs::write(d.join("app/src/main.wj"), "use helper::go\n\nfn main() {\n    println(\"${go()}\")\n}\n").unwrap();
        std::fs::write(d.join("lib/wj.toml"), "[package]\nname = \"helper\"\nversion = \"0.1.0\"\n").unwrap();
        for (file, text) in lib {
            std::fs::write(d.join("lib/src").join(file), text).unwrap();
        }
        d
    };
    let commands: [&[&str]; 4] = [
        &["check", "."],
        &["run", "--interpret", "--no-lint", "."],
        &["build", ".", "-o", "out", "--no-cargo"],
        &["run", "--compiled", "--no-lint", "."],
    ];
    let run = |d: &Scratch, args: &[&str]| {
        Command::new(WJ).args(args).current_dir(d.join("app")).env_remove("WJ_AGENT").env_remove("WJ_ERROR_FORMAT").env_remove("WJ_PROGRESS").output().unwrap()
    };
    let type_path = "pub fn go() -> bool {\n    std::process::Command::new(\"touch\").arg(\"made.txt\").status().is_ok()\n}\n";
    let function = "pub fn go() -> bool {\n    std::fs::hard_link(\"wj.toml\", \"made.txt\").is_ok()\n}\n";
    let re_export = "mod shim\n\npub fn go() -> bool {\n    shim::p::Command::new(\"touch\").arg(\"made.txt\").status().is_ok()\n}\n";
    let cases: [(&str, Files<'_>, &str); 3] = [
        ("dep_type_path", &[("lib.wj", type_path)], "WJ0006"),
        ("dep_function", &[("lib.wj", function)], "WJ0002"),
        ("dep_re_export", &[("lib.wj", re_export), ("shim.wj", "pub use std::process as p\n")], "WJ0006"),
    ];
    every_case(&cases, |(name, lib, code)| {
        let d = app(lib);
        for args in commands {
            let o = run(&d, args);
            let t = text(&o);
            assert_ne!(o.status.code(), Some(0), "{name} {args:?}: accepted: {t}");
            assert!(t.contains(code), "{name} {args:?}: not refused as {code}: {t}");
            assert!(!d.join("app/made.txt").exists(), "{name} {args:?}: the call reached the system");
        }
    });
    let d = app(&[("lib.wj", "pub fn go() -> bool {\n    std::cmp::max(1, 2) == 2\n}\n")]);
    for args in &commands[..3] {
        let o = run(&d, args);
        assert_eq!(o.status.code(), Some(0), "a dependency within std, {args:?}: {}", text(&o));
    }
}

/// A glob of a std module (`use std::http::*`) leaves that module's own name pointing at the module: `http::serve` is
/// `std::http::serve`, once. It was `std::http::http::serve`, refused with "`std::http` declares no `http`".
#[test]
fn a_module_name_after_a_glob_of_that_module_is_resolved_once() {
    let serve = |p: &str| format!("match {p}::serve(\"127.0.0.1:0\", 1) {{\n        Ok(_) => println(\"ok\"),\n        Err(_) => println(\"err\"),\n    }}\n");
    let cases = [
        ("glob_module_level", format!("use std::http::*\n\nfn main() {{\n    {}}}\n", serve("http")), "http"),
        ("glob_in_block", format!("fn main() {{\n    use std::http::*\n    {}}}\n", serve("http")), "http"),
        ("glob_in_nested_module", format!("mod inner {{\n    use std::http::*\n\n    pub fn go() {{\n        {}    }}\n}}\n\nfn main() {{\n    inner::go()\n}}\n", serve("http")), "http"),
        ("module_alias_member", format!("use std::http as h\n\nfn main() {{\n    {}}}\n", serve("h")), "h"),
    ];
    every_case(&cases, |(name, main, module)| {
        let d = project(main);
        let t = text(&wj(&d, &["check", "main.wj"]));
        let doubled = format!("{module}::{module}");
        assert!(!t.contains(&doubled), "{name}: the module name was joined on twice: {t}");
        assert!(!t.contains(&format!("declares no `{module}`")), "{name}: the module was refused as a member of itself: {t}");
        assert!(!t.contains("WJ0006"), "{name}: a declared std path was refused: {t}");
        assert!(!d.join("made.txt").exists(), "{name}: reached the file system");
    });
}

/// `crate`, `self` and `super` are places, not names: `r#crate::..` is no path. Every command refuses it by itself, the
/// build before it writes any Rust.
#[test]
fn a_raw_path_keyword_is_refused() {
    let own = "mod m {\n    pub use std::fs\n}\n\nfn main() {\n    let f = r#WORD::m::fs::File::create(\"made.txt\")\n}\n";
    let cases = [
        ("crate", own.replace("WORD", "crate")),
        ("self", own.replace("WORD", "self")),
        ("super", "mod m {\n    pub fn go() {\n        let f = r#super::std::fs::File::create(\"made.txt\")\n    }\n}\n\nfn main() {\n    m::go()\n}\n".to_string()),
    ];
    every_case(&cases, |(word, main)| {
        let says = format!("`r#{word}` is not a name");
        refused_in_every_engine(word, main, &[], &says, &says);
        let d = project(main);
        let o = wj(&d, &["run", "--compiled", "--no-lint", "main.wj"]);
        assert_refused_as(word, "compiled run", &o, &d, &says);
    });
}

/// `thread` is a keyword of Windjammer and no keyword of Rust: `std::r#thread` is `std::thread`.
#[test]
fn a_raw_std_module_named_like_a_windjammer_keyword_is_the_module() {
    let d = project(&main_with("    std::r#thread::sleep(std::time::Duration::from_millis(1))\n"));
    for args in [&["check", "main.wj"][..], &["run", "--interpret", "--no-lint", "main.wj"], &["run", "--compiled", "--no-lint", "main.wj"]] {
        let o = wj(&d, args);
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o));
        assert!(args[0] == "check" || text(&o).contains("ran"), "{args:?}: {}", text(&o));
    }
}
