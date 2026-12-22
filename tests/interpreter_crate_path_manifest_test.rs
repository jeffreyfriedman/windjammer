//! A `crate::a::b::f` path in a test file that nothing declares (t-278184). The error is a name that does not exist
//! (WJ0006, as in the compiled build), never "not implemented by the interpreter", and the manifest decides its text:
//! with no `wj.toml` above it the file is a loose script and is told so, inside a package it is told only that the
//! package has no such item.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;
use windjammer::interpreter::{ErrorKind, Interpreter};

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const PACKAGE: &str = "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n\n[lib]\n";
const LOOSE: &str = "cannot be resolved (WJ0006): this file is not in a package (no wj.toml in or above its directory), so `crate::` names only this script and the files beside it; add a wj.toml at the package root\n";
const TEST_FILE: &str = "src/rendering/t_test.wj";

fn write(dir: &Scratch, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// A source tree with a `Vec3` module and one test file: `imports`, then a test with `body`.
fn project(tag: &str, manifest: Option<&str>, imports: &str, body: &str) -> Scratch {
    let dir = Scratch::new(&format!("crate-path-{tag}"));
    let above = dir.path().ancestors().find(|d| d.join("wj.toml").is_file());
    assert!(
        above.is_none(),
        "a stray wj.toml in {above:?} puts every scratch directory in a package"
    );
    if let Some(text) = manifest {
        write(&dir, &[("wj.toml", text)]);
    }
    write(
        &dir,
        &[
            ("src/lib.wj", "pub mod math\npub mod rendering\n"),
            ("src/math/mod.wj", "pub mod vec3\n"),
            (
                "src/math/vec3.wj",
                "pub struct Vec3 { pub x: f32, pub y: f32 }\nimpl Vec3 {\n    pub fn new(x: f32, y: f32) -> Vec3 { Vec3 { x: x, y: y } }\n}\n",
            ),
            ("src/rendering/mod.wj", "pub mod t_test\n"),
            (TEST_FILE, &format!("{imports}\npub fn test_it() {{\n    {body}\n}}\n")),
        ],
    );
    dir
}

fn wj(dir: &Scratch, args: &[&str]) -> (i32, String) {
    let o = Command::new(WJ)
        .args(args)
        .current_dir(dir.path())
        .env_remove("WJ_CAPS")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    (o.status.code().unwrap_or(-1), text)
}

/// The interpreted test run fails, and its first error line is exactly `error: {expected}`.
fn assert_error(dir: &Scratch, expected: &str) {
    let (code, text) = wj(dir, &["test", "--interpret"]);
    assert_ne!(code, 0, "{text}");
    let first = text
        .split_inclusive('\n')
        .find(|l| l.starts_with("error: "))
        .unwrap_or_else(|| panic!("no error line:\n{text}"));
    assert_eq!(first, format!("error: {expected}"), "{text}");
}

const VEC3: &str = "use crate::math::vec3::Vec3\n";
const VEC3_BODY: &str = "let v = Vec3::new(1.0, 2.0)\n    assert(v.x + v.y == 3.0, \"sum\")";

#[test]
fn a_crate_path_resolves_inside_a_package() {
    let (code, text) = wj(
        &project("with", Some(PACKAGE), VEC3, VEC3_BODY),
        &["test", "--interpret"],
    );
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
fn outside_a_package_the_error_says_what_is_missing() {
    let imported = project("loose-import", None, VEC3, VEC3_BODY);
    assert_error(
        &imported,
        &format!("`crate::math::vec3::Vec3::new` {LOOSE}"),
    );
    let direct = project("loose-direct", None, "", "crate::math::vec3::nope(1.0)");
    assert_error(&direct, &format!("`crate::math::vec3::nope` {LOOSE}"));
}

#[test]
fn the_compiled_build_of_a_loose_file_gives_the_same_code() {
    let dir = project("loose-build", None, VEC3, VEC3_BODY);
    let (code, text) = wj(&dir, &["build", "--no-cargo", TEST_FILE]);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("error[WJ0006]"), "{text}");
}

#[test]
fn inside_a_package_the_error_never_asks_for_a_manifest() {
    let missing = |path: &str, owner: &str| {
        format!("`{path}` cannot be resolved (WJ0006): {owner} has no item by that path\n")
    };
    let direct = project(
        "pkg-direct",
        Some(PACKAGE),
        "",
        "crate::math::vec3::nope(1.0)",
    );
    assert_error(&direct, &missing("crate::math::vec3::nope", "package `rp`"));
    let imported = project(
        "pkg-import",
        Some(PACKAGE),
        "use crate::nomod::f\n",
        "f(1.0)",
    );
    assert_error(&imported, &missing("crate::nomod::f", "package `rp`"));
    let module = project(
        "pkg-module",
        Some(PACKAGE),
        "use crate::nomod\n",
        "nomod::f(1.0)",
    );
    assert_error(&module, &missing("crate::nomod::f", "package `rp`"));
    // a manifest that names no package still makes the directory one
    let nameless = project(
        "pkg-nameless",
        Some("[workspace]\n"),
        "use crate::nomod\n",
        "nomod::f(1.0)",
    );
    assert_error(&nameless, &missing("crate::nomod::f", "this package"));
}

/// `crate::native::twice` is hand-written Rust the package's Cargo library declares: the item exists, and without a
/// crate host it is the interpreter that cannot run it.
#[test]
fn a_rust_module_of_the_package_is_not_a_missing_item() {
    let dir = Scratch::new("crate-path-rust");
    write(
        &dir,
        &[
            ("wj.toml", "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n"),
            (
                "Cargo.toml",
                "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "pub mod native;\n"),
            ("src/native.rs", "pub fn twice(x: i64) -> i64 { x * 2 }\n"),
            (
                "src/main.wj",
                "use crate::native\n\nfn main() {\n    native::twice(2)\n}\n",
            ),
        ],
    );
    let mut it = Interpreter::new();
    it.load_program_at(&dir.join("src/main.wj")).unwrap();
    let e = it.call_main().unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            ErrorKind::Unsupported,
            "`rp::native::twice` is not implemented by the interpreter"
        )
    );
}
