#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! A bare import (`use one::get`) starts at the same module in both engines and in `wj check`: the module beside the file,
//! else one at the crate root. Where the word names two modules, every command refuses the import (WJ0225).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;

const ROOT_ONE: &str = "pub fn get() -> string { \"root\" }\npub struct P { pub x: int }\n";
const NEAR_ONE: &str = "pub fn get() -> string { \"near\" }\npub struct P { pub x: int }\n";
const MAIN: &str = "mod one\nmod a\nfn main() { println(a::user::go()) }\n";
const FOLDER: &str = "pub mod one\npub mod user\n";
const GO: &str = "pub fn go() -> string { get() }\n";

/// The files of a program: name and text.
type Files<'t> = Vec<(&'t str, &'t str)>;

fn program(tag: &str, files: &[(&str, &str)]) -> Scratch {
    let dir = Scratch::new(&format!("bare-import-{tag}"));
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn wj(dir: &Scratch, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .current_dir(&**dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (
        out.status.success(),
        text(&out.stdout),
        format!("{}{}", text(&out.stdout), text(&out.stderr)),
    )
}

/// Every command stops on the program and says each of `words`.
fn refused(dir: &Scratch, words: &[&str]) {
    for args in [
        &["check", "."][..],
        &["run", "--interpret", "main.wj"],
        &["run", "--compiled", "main.wj"],
        &["build", "main.wj", "--no-cargo", "-o", "out"],
    ] {
        let (ok, _, text) = wj(dir, args);
        assert!(!ok, "{args:?} must refuse the program:\n{text}");
        for word in words {
            assert!(text.contains(word), "{args:?} must say `{word}`:\n{text}");
        }
    }
}

/// The lines that the program prints, the same in both engines.
fn prints(dir: &Scratch, main: &str, lines: &[&str]) {
    for engine in ["--interpret", "--compiled"] {
        let (ok, out, text) = wj(dir, &["run", engine, main]);
        assert!(ok, "{engine}:\n{text}");
        let all: Vec<&str> = out.lines().collect();
        assert!(
            all.ends_with(lines),
            "{engine} must print {lines:?}:\n{text}"
        );
    }
}

// Must-fail: without `resolve::unclear_imports` the interpreter prints `root`, the compiled program `near`.
#[test]
fn an_import_that_names_two_modules_is_refused_by_every_command() {
    let dir = program(
        "refused",
        &[
            ("main.wj", MAIN),
            ("one.wj", ROOT_ONE),
            ("a/mod.wj", FOLDER),
            ("a/one.wj", NEAR_ONE),
            ("a/user.wj", &format!("use one::get\n{GO}")),
        ],
    );
    refused(
        &dir,
        &[
            "WJ0225",
            "`one` names two modules here: `crate::a::one` and `crate::one`",
            "start the import with `crate::a::one` or with `crate::one`",
        ],
    );
}

#[test]
fn every_form_of_the_import_is_refused() {
    let call = |body: &str| format!("pub fn go() -> string {{ {body} }}\n");
    let forms = [
        ("module", format!("use one\n{}", call("one::get()"))),
        ("group", format!("use one::{{get, P}}\n{GO}")),
        ("glob", format!("use one::*\n{GO}")),
        ("alias", format!("use one::get as g\n{}", call("g()"))),
        ("reexport", format!("pub use one::get\n{GO}")),
        (
            "type",
            format!("use one::P\n{}", call("\"${P { x: 1 }.x}\"")),
        ),
        ("body", call("\n    use one::get\n    get()\n")),
        (
            "other-import",
            format!("use crate::one\nuse one::get\n{GO}"),
        ),
        (
            "inline-module",
            format!(
                "pub mod inner {{\n    use one::get\n    {GO}}}\n{}",
                call("inner::go()")
            ),
        ),
    ];
    for (tag, user) in &forms {
        let dir = program(
            tag,
            &[
                ("main.wj", MAIN),
                ("one.wj", ROOT_ONE),
                ("a/mod.wj", FOLDER),
                ("a/one.wj", NEAR_ONE),
                ("a/user.wj", user),
            ],
        );
        let (ok, _, text) = wj(&dir, &["check", "."]);
        assert!(
            !ok && text.contains("WJ0225") && text.contains("`crate::a::one` and `crate::one`"),
            "{tag}:\n{text}"
        );
        assert_eq!(
            text.matches("WJ0225]").count(),
            1,
            "{tag} is one report:\n{text}"
        );
    }
}

/// The second module can be a folder, a module written in `main.wj`, the folder's own module, or what another import calls so.
#[test]
fn wherever_the_two_modules_come_from_the_import_is_refused() {
    let user = format!("use one::get\n{GO}");
    let main = MAIN;
    let inline = MAIN.replacen(
        "mod one\n",
        "mod one { pub fn get() -> string { \"root\" } }\n",
        1,
    );
    let no_one = MAIN.replacen("mod one\n", "", 1);
    let x = MAIN.replacen("mod one", "mod x", 1);
    let deep = MAIN.replace("a::user", "a::one::user");
    let as_one = format!("use crate::x as one\n{user}");
    let std_one =
        "use std::fs as one\nuse one::exists\npub fn go() -> string { \"${exists(\"none\")}\" }\n";
    let whole = "use a as inner\npub fn go() -> string { inner::get() }\n";
    let cases: [(&str, &str, Files); 6] = [
        (
            "same-as-folder",
            "`crate::a::a` and `crate::a`",
            vec![
                ("main.wj", &no_one),
                (
                    "a/mod.wj",
                    "pub mod a\npub mod user\npub fn get() -> string { \"root\" }\n",
                ),
                ("a/a.wj", NEAR_ONE),
                ("a/user.wj", whole),
            ],
        ),
        (
            "folders",
            "`crate::a::one` and `crate::one`",
            vec![
                ("main.wj", main),
                ("one/mod.wj", ROOT_ONE),
                ("a/mod.wj", FOLDER),
                ("a/one/mod.wj", NEAR_ONE),
                ("a/user.wj", &user),
            ],
        ),
        (
            "in-main",
            "`crate::a::one` and `crate::one`",
            vec![
                ("main.wj", &inline),
                ("a/mod.wj", FOLDER),
                ("a/one.wj", NEAR_ONE),
                ("a/user.wj", &user),
            ],
        ),
        (
            "own-folder",
            "`crate::a::one` and `crate::one`",
            vec![
                ("main.wj", &deep),
                ("one.wj", ROOT_ONE),
                ("a/mod.wj", "pub mod one\n"),
                (
                    "a/one/mod.wj",
                    "pub mod user\npub fn get() -> string { \"near\" }\n",
                ),
                ("a/one/user.wj", &user),
            ],
        ),
        (
            "import-as",
            "`crate::a::one` and `crate::x`, which this file imports under that name",
            vec![
                ("main.wj", &x),
                ("x.wj", ROOT_ONE),
                ("a/mod.wj", FOLDER),
                ("a/one.wj", NEAR_ONE),
                ("a/user.wj", &as_one),
            ],
        ),
        (
            "std-module",
            "`crate::a::one` and `std::fs`, which this file imports under that name",
            vec![
                ("main.wj", &no_one),
                ("a/mod.wj", FOLDER),
                (
                    "a/one.wj",
                    "pub fn exists(p: string) -> bool { p == \"none\" }\n",
                ),
                ("a/user.wj", std_one),
            ],
        ),
    ];
    for (tag, both, files) in &cases {
        let dir = program(tag, files);
        let (ok, _, text) = wj(&dir, &["check", "."]);
        assert!(
            !ok && text.contains("WJ0225") && text.contains(both),
            "{tag}:\n{text}"
        );
    }
}

#[test]
fn a_package_and_a_module_of_one_name_are_refused() {
    let dir = program(
        "package",
        &[
            ("wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\none = { path = \"one\" }\n"),
            ("src/main.wj", "mod a\nfn main() { println(a::user::go()) }\n"),
            ("src/a/mod.wj", FOLDER),
            ("src/a/one.wj", NEAR_ONE),
            ("src/a/user.wj", "use one\npub fn go() -> string { one::get() }\n"),
            ("one/wj.toml", "[package]\nname = \"one\"\nversion = \"0.1.0\"\n"),
            ("one/src/lib.wj", ROOT_ONE),
        ],
    );
    for args in [
        &["check", "src"][..],
        &["run", "--interpret", "src/main.wj"],
        &["run", "--compiled", "src/main.wj"],
    ] {
        let (ok, _, text) = wj(&dir, args);
        assert!(
            !ok && text.contains("WJ0225")
                && text.contains("`crate::a::one` and the package `one`"),
            "{args:?}:\n{text}"
        );
    }
}

/// With one module of that name the import means it, and the spellings that the error suggests mean one module each.
// Must-fail: without `place_imports` the interpreter does not find `near`, `folder` and `text`.
#[test]
fn a_clear_import_means_the_same_module_in_both_engines() {
    let main = "mod one\nmod a\nfn main() {\n    println(a::user::all())\n    println(a::inside())\n    println(a::deep::go())\n}\n";
    let user = "use near::get as near\nuse a::folder\nuse only_root::get as root\nuse crate::a::one::get as this_one\nuse crate::one::get as root_one\nuse text::shout\n\
                pub fn all() -> string { \"${near()} ${folder()} ${root()} ${this_one()} ${root_one()} ${shout()}\" }\n";
    let folder = "pub mod one\npub mod near\npub mod text\npub mod user\npub mod deep\nuse one::get\npub fn folder() -> string { \"folder\" }\npub fn inside() -> string { get() }\n";
    let dir = program(
        "clear",
        &[
            (
                "main.wj",
                &main.replacen("mod a", "mod only_root\nmod a", 1),
            ),
            ("one.wj", ROOT_ONE),
            ("only_root.wj", ROOT_ONE),
            ("a/mod.wj", folder),
            ("a/one.wj", NEAR_ONE),
            ("a/near.wj", NEAR_ONE),
            // a module of the program named like one of std
            ("a/text.wj", "pub fn shout() -> string { \"TEXT\" }\n"),
            ("a/user.wj", user),
            // `a/deep/mod.wj` is the module `a::deep`: no file stands beside it, so `one` is the one at the root
            ("a/deep/mod.wj", &format!("use one::get\n{GO}")),
        ],
    );
    let (ok, _, text) = wj(&dir, &["check", "."]);
    assert!(ok, "{text}");
    prints(
        &dir,
        "main.wj",
        &["near folder root near root TEXT", "near", "root"],
    );
}

/// The rename of an imported function or constant holds when two modules declare a type of one name.
// Must-fail: without `imports_a_value` the interpreter does not find `g`.
#[test]
fn a_renamed_function_is_found_beside_two_types_of_one_name() {
    let one = format!("{ROOT_ONE}pub const LIMIT: int = 7\n");
    let user = "use crate::one::get as g\nuse crate::one::LIMIT as most\npub fn go() -> string { \"${g()} ${most}\" }\n";
    let dir = program(
        "renamed",
        &[
            ("main.wj", MAIN),
            ("one.wj", &one),
            ("a/mod.wj", FOLDER),
            ("a/one.wj", NEAR_ONE),
            ("a/user.wj", user),
        ],
    );
    prints(&dir, "main.wj", &["root 7"]);
}

/// A bare import inside of a package means the package's own module, never one of the program that uses it.
// Must-fail: with the program's root alone in `outer_roots` the interpreter prints `app app`.
#[test]
fn a_bare_import_in_a_package_does_not_reach_the_program() {
    let dir = program(
        "in-package",
        &[
            ("wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlibx = { path = \"libx\" }\n"),
            ("src/main.wj", "mod one\nmod beside\nuse libx::a::user\nfn main() { println(\"${user::go()} ${one::get()} ${beside::go()}\") }\n"),
            // the package itself is not a module beside this file
            ("src/beside.wj", "use libx::one::get\npub fn go() -> string { get() }\n"),
            ("src/one.wj", "pub fn get() -> string { \"app\" }\n"),
            ("libx/wj.toml", "[package]\nname = \"libx\"\nversion = \"0.1.0\"\n"),
            ("libx/src/lib.wj", "pub mod one\npub mod a\n"),
            ("libx/src/one.wj", "pub fn get() -> string { \"libx\" }\n"),
            ("libx/src/a/mod.wj", "pub mod user\npub mod near\n"),
            ("libx/src/a/near.wj", "pub fn near() -> string { \"beside\" }\n"),
            ("libx/src/a/user.wj", "use one::get\nuse near::near\npub fn go() -> string { \"${get()} ${near()}\" }\n"),
        ],
    );
    prints(&dir, "src/main.wj", &["libx beside app libx"]);

    // what only the program has, the package does not
    std::fs::write(dir.join("src/only_app.wj"), ROOT_ONE).unwrap();
    std::fs::write(
        dir.join("src/main.wj"),
        "mod only_app\nuse libx::a::user\nfn main() { println(user::go()) }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("libx/src/a/user.wj"),
        format!("use only_app::get\n{GO}"),
    )
    .unwrap();
    let (ok, _, text) = wj(&dir, &["run", "--interpret", "src/main.wj"]);
    assert!(!ok && !text.contains("root"), "{text}");

    // two modules of the package share the name: its paths are named from its own root
    std::fs::write(dir.join("libx/src/a/mod.wj"), "pub mod user\npub mod one\n").unwrap();
    std::fs::write(dir.join("libx/src/a/one.wj"), NEAR_ONE).unwrap();
    std::fs::write(
        dir.join("libx/src/a/user.wj"),
        format!("use one::get\n{GO}"),
    )
    .unwrap();
    let (ok, _, text) = wj(&dir, &["run", "--interpret", "src/main.wj"]);
    assert!(
        !ok && text.contains("WJ0225") && text.contains("`crate::a::one` and `crate::one`"),
        "{text}"
    );
}

/// `wj check` judges what comes in through a bare import like any other import.
#[test]
fn the_checker_follows_a_bare_import() {
    let helper = "pub fn there(p: string) -> bool { p == \"none\" }\nfn hidden() -> int { 1 }\npub fn two(a: int, b: int) -> int { a + b }\n";
    let user = "use helper::{there, two, hidden}\npub fn go() -> bool { there(\"none\") }\npub fn sum() -> int { two(1) + hidden() }\n";
    let dir = program(
        "checked",
        &[
            (
                "main.wj",
                "mod a\nfn main() { println(\"${a::user::go()}\") }\n",
            ),
            ("a/mod.wj", "pub mod helper\npub mod user\n"),
            ("a/helper.wj", helper),
            ("a/user.wj", user),
        ],
    );
    let (_, _, text) = wj(&dir, &["check", "."]);
    for code in ["WJ0019", "WJ0013"] {
        assert!(text.contains(code), "{code} is missing:\n{text}");
    }

    let user = |call: &str| {
        format!("use helper::files\npub fn go() -> bool {{ files::{call}(\"none\") }}\n")
    };
    for (call, declared) in [("exists", true), ("no_such_function", false)] {
        std::fs::write(dir.join("a/helper.wj"), "pub use std::fs as files\n").unwrap();
        std::fs::write(dir.join("a/user.wj"), user(call)).unwrap();
        let (ok, _, text) = wj(&dir, &["check", "."]);
        assert_eq!(
            ok, declared,
            "`{call}` in std::fs through the module beside the file:\n{text}"
        );
    }
    std::fs::write(
        dir.join("a/user.wj"),
        "use helper::files::no_such_function\npub fn go() -> bool { true }\n",
    )
    .unwrap();
    let (ok, _, text) = wj(&dir, &["check", "."]);
    assert!(!ok, "{text}");
}

/// A build, and the compiled run that builds, stops on a call into a module that the file does not import, as `wj check` does.
// Must-fail: without `UNKNOWN_MODULE` in `resolver_errors` the compiled run prints `near`.
#[test]
fn a_compiled_run_refuses_a_call_into_a_module_that_is_not_imported() {
    let main = MAIN.replacen("mod one\n", "", 1);
    let user = "pub fn go() -> string { one::get() }\n";
    let dir = program(
        "not-imported",
        &[
            ("main.wj", &main),
            ("a/mod.wj", FOLDER),
            ("a/one.wj", NEAR_ONE),
            ("a/user.wj", user),
        ],
    );
    refused(&dir, &["WJ0002", "cannot find module `one` in this scope"]);

    // a module of its own hides the one beside the file
    let user = "pub mod one { pub fn get() -> string { \"own\" } }\nuse one::get\npub fn go() -> string { get() }\n";
    let dir = program(
        "own-module",
        &[
            ("main.wj", &main),
            ("a/mod.wj", FOLDER),
            ("a/one.wj", "pub fn other() -> int { 1 }\n"),
            ("a/user.wj", user),
        ],
    );
    let (ok, _, text) = wj(&dir, &["check", "."]);
    assert!(ok, "{text}");

    // an imported function of that name is no second module, and hides none
    let user = "use std::env::args as one\nuse one::get\npub fn go() -> string { \"${get()}${one().len() * 0}\" }\n";
    let near = [
        ("a/mod.wj", FOLDER),
        ("a/one.wj", NEAR_ONE),
        ("a/user.wj", user),
    ];
    let dir = program(
        "imported-function",
        &[&[("main.wj", main.as_str())][..], &near].concat(),
    );
    let (ok, _, text) = wj(&dir, &["check", "."]);
    assert!(ok, "{text}");
    let dir = program(
        "imported-function-two",
        &[&[("main.wj", MAIN), ("one.wj", ROOT_ONE)][..], &near].concat(),
    );
    let (ok, _, text) = wj(&dir, &["check", "."]);
    assert!(
        !ok && text.contains("`crate::a::one` and `crate::one`"),
        "{text}"
    );

    let user = "pub fn go() -> string { use one; one::get() }\n";
    let dir = program(
        "body-import",
        &[
            ("main.wj", &main),
            ("a/mod.wj", FOLDER),
            ("a/one.wj", NEAR_ONE),
            ("a/user.wj", user),
        ],
    );
    let (_, _, text) = wj(&dir, &["check", "."]);
    assert!(
        !text.contains("cannot find module"),
        "the body imports it:\n{text}"
    );
}

/// A folder at the source root that holds no module (assets, shaders) is not a module of the program: a renamed import
/// of the package of that name means the package in `wj check`, in both engines and in the generated Rust.
// Must-fail: with the import writer deciding by the folder on disk, the build writes `use crate::one as o` and the
// compiled run does not build.
#[test]
fn a_folder_that_is_no_module_does_not_hide_a_package() {
    let dir = program(
        "folder-not-module",
        &[
            ("wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\none = { path = \"one\" }\n"),
            ("src/main.wj", "mod user\nfn main() { println(user::go()) }\n"),
            ("src/user.wj", "use one as o\npub fn go() -> string { o::get() }\n"),
            ("src/one/shade.wgsl", "// not a module\n"),
            ("one/wj.toml", "[package]\nname = \"one\"\nversion = \"0.1.0\"\n"),
            ("one/src/lib.wj", "pub fn get() -> string { \"package\" }\n"),
        ],
    );
    let (ok, _, text) = wj(&dir, &["check", "src"]);
    assert!(ok, "{text}");
    let (ok, _, text) = wj(&dir, &["build", "src/main.wj", "--no-cargo", "-o", "out"]);
    assert!(ok, "{text}");
    let user = std::fs::read_to_string(dir.join("out/user.rs")).unwrap();
    assert!(
        user.contains("use one as o;") && !user.contains("crate::one"),
        "the import names the package:\n{user}"
    );
    prints(&dir, "src/main.wj", &["package"]);
}
