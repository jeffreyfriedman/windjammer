//! A path into the caller's own package that nothing declares (t-278184). The error is a name that does not exist, never
//! "not implemented by the interpreter", in every spelling of the path and with the code of the compiled build: WJ0002 for
//! a function its module doesn't have, WJ0006 for a module or type. The manifest decides the text of a `crate::` path: with
//! no `wj.toml` above it the file is a loose script and is told so, inside a package it never is.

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
    assert_error(
        &direct,
        "cannot find function `nope` in `crate::math::vec3` (WJ0002)\n",
    );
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

/// The first `WJ` code of an error in `text`: `error[WJ0002]: ..` compiled, `error: .. (WJ0002)` interpreted.
fn code_of(text: &str) -> &str {
    let line = text
        .lines()
        .find(|l| l.starts_with("error"))
        .unwrap_or_else(|| panic!("no error line:\n{text}"));
    let at = line
        .find("WJ")
        .unwrap_or_else(|| panic!("no code:\n{text}"));
    &line[at..at + 6]
}

/// Every spelling of a path into the package, in both engines: the code is the same one, the exit is 1, and the
/// interpreter names the module it looked in.
#[test]
fn every_spelling_of_a_missing_item_has_the_code_of_the_compiled_program() {
    let function = |owner: &str| format!("cannot find function `nope` in `{owner}` (WJ0002)");
    let item = |path: &str| {
        format!("`{path}` cannot be resolved (WJ0006): package `rp` has no item by that path")
    };
    let cases = [
        ("", "crate::geo::nope(1)", function("crate::geo")),
        ("use crate::geo\n", "geo::nope(1)", function("crate::geo")),
        (
            "use crate::geo as g\n",
            "g::nope(1)",
            function("crate::geo"),
        ),
        ("mod math\n", "math::nope(1)", function("crate::math")),
        (
            "use crate::geo\n",
            "geo::inner::nope(1)",
            function("crate::geo::inner"),
        ),
        (
            "use crate::geo::inner\n",
            "inner::up()",
            function("crate::geo"),
        ),
        ("", "crate::nope(1)", function("crate")),
        ("", "self::nope(1)", function("crate")),
        (
            "use crate::geo\n",
            "geo::outer::f(1)",
            item("crate::geo::outer::f"),
        ),
        (
            "",
            "crate::geo::Shape::new(1)",
            item("crate::geo::Shape::new"),
        ),
        ("", "crate::nomod::f(1)", item("crate::nomod::f")),
        ("use crate::nomod\n", "nomod::f(1)", item("crate::nomod::f")),
    ];
    for (i, (imports, call, expected)) in cases.iter().enumerate() {
        let dir = Scratch::new(&format!("crate-path-spelling-{i}"));
        // the compiled build checks every module, so the bad call stands in `inner` only when it is the one called
        let inner = if *call == "inner::up()" {
            "super::nope(1)"
        } else {
            "1"
        };
        write(
            &dir,
            &[
                ("wj.toml", "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n"),
                ("src/math.wj", "pub fn yes() -> int { 1 }\n"),
                (
                    "src/geo/mod.wj",
                    "pub mod inner\npub fn yes() -> int { 1 }\n",
                ),
                (
                    "src/geo/inner.wj",
                    &format!("pub fn up() -> int {{ {inner} }}\n"),
                ),
                (
                    "src/main.wj",
                    &format!("{imports}\nfn main() {{\n    let _ = {call}\n}}\n"),
                ),
            ],
        );
        let (code, interpreted) = wj(&dir, &["run", "--interpret", "src/main.wj"]);
        assert_eq!(code, 1, "{call}: {interpreted}");
        assert!(
            interpreted.starts_with(&format!("error: {expected}\n")),
            "{call}: {interpreted}"
        );
        let (code, compiled) = wj(&dir, &["run", "--compiled", "src/main.wj"]);
        assert_eq!(code, 1, "{call}: {compiled}");
        assert_eq!(
            code_of(&interpreted),
            code_of(&compiled),
            "{call}: {compiled}"
        );
    }
}

/// `geo::f` in a package called `geo` that has a module `geo` is that module, not the package root.
#[test]
fn a_module_named_like_its_package_is_that_module() {
    let dir = Scratch::new("crate-path-same-name");
    write(
        &dir,
        &[
            (
                "wj.toml",
                "[package]\nname = \"geo\"\nversion = \"0.1.0\"\n",
            ),
            ("src/geo.wj", "pub fn yes() -> int { 1 }\n"),
            (
                "src/main.wj",
                "use crate::geo\n\nfn main() {\n    let _ = geo::nope(1)\n}\n",
            ),
        ],
    );
    assert!(wj(&dir, &["run", "--interpret", "src/main.wj"])
        .1
        .starts_with("error: cannot find function `nope` in `crate::geo` (WJ0002)\n"));
}

/// `Shape` is declared, so `Shape::nope` may be an item only the compiled program has (a derive, a blanket impl).
#[test]
fn a_function_of_a_declared_type_is_not_called_missing() {
    let dir = Scratch::new("crate-path-declared");
    write(
        &dir,
        &[
            ("wj.toml", "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n"),
            ("src/geo.wj", "pub struct Shape { pub x: int }\n"),
            (
                "src/main.wj",
                "fn main() {\n    let _ = crate::geo::Shape::nope(1)\n}\n",
            ),
        ],
    );
    let (code, text) = wj(&dir, &["run", "--interpret", "src/main.wj"]);
    assert_eq!(code, 2, "{text}");
    assert!(
        text.contains("cannot resolve `crate::geo::Shape::nope`"),
        "{text}"
    );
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
