//! A package's own Rust half under `wj test --interpret` (docs/design/interp-package-rust-half.md,
//! ADR-0031), and the loader cases found with it (rc.5 downstream packages).
//!
//! The oracle is the compiled loop on the same package: a database package's layout (`wj build src
//! -o gen`, then `wj test --compiled`), where rustc links the hand-written Rust. Every case also
//! runs once with a wrong expectation (the mutation), which both loops must report as a failure, so
//! a pass is never the host agreeing with itself.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn text(o: &Output) -> String {
    format!(
        "status {:?}\n--- stdout\n{}\n--- stderr\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn wj(dir: &Path, args: &[&str]) -> Output {
    Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .env_remove("WJ_CAPS")
        .env_remove("WJ_AGENT")
        .output()
        .unwrap()
}

fn runtime_path() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("windjammer-runtime")
        .display()
        .to_string()
}

/// `wj test --interpret tests`, then (when `compiled`) the compiled loop; both must agree on
/// success.
fn both_loops(dir: &Path, compiled: bool) -> (Output, Option<Output>) {
    let interp = wj(dir, &["test", "--interpret", "tests"]);
    if !compiled {
        return (interp, None);
    }
    let _ = std::fs::remove_dir_all(dir.join("gen"));
    let t = wj(
        dir,
        &[
            "build",
            "src",
            "-o",
            "gen",
            "--library",
            "--module-file",
            "--no-cargo",
            "--no-generate-cargo-toml",
            "--no-lint",
        ],
    );
    assert!(t.status.success(), "transpile failed\n{}", text(&t));
    (interp, Some(wj(dir, &["test", "--compiled", "tests"])))
}

/// Both loops pass; then the mutated test fails in both.
fn parity(dir: &Path, test_file: &str, good: &str, bad: &str, compiled: bool) {
    let (i, c) = both_loops(dir, compiled);
    assert!(i.status.success(), "interpreted\n{}", text(&i));
    if let Some(c) = &c {
        assert!(c.status.success(), "compiled\n{}", text(c));
    }
    let path = dir.join("tests").join(test_file);
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(
        body.contains(good),
        "mutation anchor `{good}` not in {test_file}"
    );
    std::fs::write(&path, body.replace(good, bad)).unwrap();
    let (i, c) = both_loops(dir, compiled);
    assert!(
        !i.status.success(),
        "the mutated test passed interpreted\n{}",
        text(&i)
    );
    if let Some(c) = &c {
        assert!(
            !c.status.success(),
            "the mutated test passed compiled\n{}",
            text(c)
        );
    }
    std::fs::write(&path, body).unwrap();
}

// ---- a database package: `extern fn` whose body is `#[no_mangle] pub extern "C" fn` in ffi/ ----

const FFI_BITS: &str = r#"use windjammer_runtime::ffi::{ffi_to_string, string_to_ffi, FfiString};

#[no_mangle]
pub extern "C" fn pkgrs_from_bits_ffi(bits: u64) -> f64 {
    f64::from_bits(bits)
}

#[no_mangle]
pub extern "C" fn pkgrs_greet_ffi(name: FfiString) -> FfiString {
    string_to_ffi(format!("hello, {}", ffi_to_string(name)))
}

#[no_mangle]
pub extern "C" fn pkgrs_sum_ffi(v: Vec<i64>) -> i64 {
    v.iter().sum()
}
"#;

const BITS_WJ: &str = "extern fn pkgrs_from_bits_ffi(bits: u64) -> f64
extern fn pkgrs_greet_ffi(name: string) -> string
extern fn pkgrs_sum_ffi(v: Vec<i64>) -> i64

pub fn one_from_bits() -> f64 {
    pkgrs_from_bits_ffi(4607182418800017408)
}

pub fn greet(name: string) -> string {
    pkgrs_greet_ffi(name)
}

pub fn total(v: Vec<i64>) -> i64 {
    pkgrs_sum_ffi(v)
}
";

const BITS_TEST: &str = "use std::test
use crate::bits::{one_from_bits, greet, total}

@test
fn from_bits_through_ffi() {
    assert_eq(one_from_bits(), 1.0)
}

@test
fn greet_through_ffi() {
    assert_eq(greet(\"db\"), \"hello, db\")
}

@test
fn sum_through_ffi() {
    let v: Vec<i64> = [1, 2, 39]
    assert_eq(total(v), 42)
}
";

fn ffi_package(dir: &Path) {
    write(
        &dir.join("wj.toml"),
        "[package]\nname = \"pkgrs\"\nversion = \"0.1.0\"\n\n[lib]\n\n[capabilities]\nffi = [\"pkgrs_from_bits_ffi\", \"pkgrs_greet_ffi\", \"pkgrs_sum_ffi\"]\n",
    );
    write(
        &dir.join("Cargo.toml"),
        &format!("[package]\nname = \"pkgrs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\nwindjammer-runtime = {{ path = {:?}, default-features = false }}\n", runtime_path()),
    );
    write(&dir.join("lib.rs"), "mod ffi;\ninclude!(\"gen/mod.rs\");\n");
    write(&dir.join("ffi/mod.rs"), "pub mod bits;\n");
    write(&dir.join("ffi/bits.rs"), FFI_BITS);
    write(&dir.join("src/mod.wj"), "pub mod bits\n");
    write(&dir.join("src/bits.wj"), BITS_WJ);
    write(&dir.join("tests/bits_test.wj"), BITS_TEST);
}

#[test]
fn ffi_externs_run_interpreted_as_compiled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("pkgrs");
    ffi_package(&dir);
    parity(
        &dir,
        "bits_test.wj",
        "assert_eq(total(v), 42)",
        "assert_eq(total(v), 43)",
        true,
    );
    parity(&dir, "bits_test.wj", "\"hello, db\"", "\"hello db\"", false);
}

#[test]
fn an_extern_without_a_grant_is_refused_before_the_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("pkgrs");
    ffi_package(&dir);
    let manifest = std::fs::read_to_string(dir.join("wj.toml")).unwrap();
    write(
        &dir.join("wj.toml"),
        &manifest.replace("\"pkgrs_greet_ffi\", ", ""),
    );
    let o = wj(&dir, &["test", "--interpret", "tests"]);
    let out = text(&o);
    assert!(
        !o.status.success() && out.contains("ffi(pkgrs_greet_ffi)"),
        "{out}"
    );
}

// ---- a hybrid package: `.wj` code calls a Rust module its Cargo `lib.rs` declares (windjammer-ui)
// ----

fn hybrid_package(dir: &Path) {
    write(&dir.join("wj.toml"), "[package]\nname = \"hy\"\nversion = \"0.1.0\"\n\n[lib]\n\n[capabilities]\nffi = [\"hy\"]\n");
    write(&dir.join("Cargo.toml"), "[package]\nname = \"hy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n");
    write(
        &dir.join("lib.rs"),
        "pub mod trace_ffi;\ninclude!(\"gen/mod.rs\");\n",
    );
    write(&dir.join("trace_ffi.rs"), "pub fn frame_count() -> i64 {\n    7\n}\n\npub fn label(name: &str) -> String {\n    format!(\"frame:{name}\")\n}\n");
    write(&dir.join("src/mod.wj"), "pub mod panel\n");
    write(
        &dir.join("src/panel.wj"),
        "use crate::trace_ffi::frame_count\n\npub fn frames() -> int {\n    frame_count() + 1\n}\n\npub fn tag(s: string) -> string {\n    crate::trace_ffi::label(&s)\n}\n",
    );
    write(
        &dir.join("tests/panel_test.wj"),
        "use std::test\nuse crate::panel::{frames, tag}\n\n@test\nfn frames_count_the_rust_frames() {\n    assert_eq(frames(), 8)\n}\n\n@test\nfn tag_through_rust() {\n    assert_eq(tag(\"a\"), \"frame:a\")\n}\n",
    );
}

#[test]
fn a_rust_module_of_the_package_runs_interpreted_as_compiled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("hy");
    hybrid_package(&dir);
    parity(
        &dir,
        "panel_test.wj",
        "assert_eq(frames(), 8)",
        "assert_eq(frames(), 9)",
        true,
    );
    parity(&dir, "panel_test.wj", "\"frame:a\"", "\"frame-a\"", false);
}

/// The same Rust module reached through a dependency: `app` -> `hy` (an app package ->
/// windjammer-ui).
#[test]
fn a_rust_module_of_a_dependency_runs_interpreted() {
    let tmp = tempfile::TempDir::new().unwrap();
    hybrid_package(&tmp.path().join("hy"));
    let app = tmp.path().join("app");
    write(&app.join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n\n[dependencies]\nhy = { path = \"../hy\" }\n\n[capabilities]\nffi = [\"hy\"]\n\n[capabilities.dependencies.hy]\nffi = [\"hy\"]\n");
    write(&app.join("src/mod.wj"), "pub mod frames\n");
    write(
        &app.join("src/frames.wj"),
        "use hy::panel::frames\n\npub fn frame_total() -> int {\n    frames() + 1\n}\n",
    );
    // the oracle: 7 frames from Rust, +1 in hy (checked compiled above), +1 here
    write(&app.join("tests/frames_test.wj"), "use std::test\nuse crate::frames::frame_total\n\n@test\nfn frame_total_counts_the_rust_frames() {\n    assert_eq(frame_total(), 9)\n}\n");
    parity(
        &app,
        "frames_test.wj",
        "assert_eq(frame_total(), 9)",
        "assert_eq(frame_total(), 10)",
        false,
    );
}

/// An `extern fn` links by symbol: a package that declares one its own `ffi` does not define (a sibling's `ffi`
/// does, as an app declares what its sibling defines) must not stop its own externs from being served.
/// The sibling really defines `sib_twice_ffi`: the control for the defined-nowhere case below.
#[test]
fn a_declared_extern_another_package_defines_does_not_block_the_host() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = linking_package(tmp.path(), true);
    let quad = std::fs::read_to_string(dir.join("src/quad.wj")).unwrap();
    write(
        &dir.join("src/quad.wj"),
        &format!("extern fn sib_twice_ffi(x: i64) -> i64\n{quad}"),
    );
    parity(
        &dir,
        "quad_test.wj",
        "assert_eq(quad(5), 20)",
        "assert_eq(quad(5), 21)",
        false,
    );
}

/// An extern nothing defines (a misspelling) is a W0021 warning naming the symbol and the file, never a refusal: the
/// compiled build accepts the declaration too, so both loops pass while nothing calls it. Must fail: a call to it traps.
#[test]
fn an_extern_nothing_defines_warns_w0021_and_only_a_call_to_it_fails() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("pkgrs");
    ffi_package(&dir);
    let bits = std::fs::read_to_string(dir.join("src/bits.wj")).unwrap();
    write(
        &dir.join("src/bits.wj"),
        &format!("extern fn pkgrs_sumo_ffi(v: Vec<i64>) -> i64\n{bits}"),
    );
    let (i, c) = both_loops(&dir, true);
    let (c, out) = (c.unwrap(), text(&i));
    assert!(
        i.status.success(),
        "a warning must not stop the load\n{out}"
    );
    assert!(c.status.success(), "compiled\n{}", text(&c));
    assert!(
        out.contains("warning: W0021: extern fn `pkgrs_sumo_ffi`")
            && out.contains("bits.wj")
            && out.contains("no package's `ffi` defines it"),
        "{out}"
    );
    assert_eq!(
        out.matches("W0021").count(),
        1,
        "the defined externs are not reported: {out}"
    );
    write(
        &dir.join("src/bits.wj"),
        &format!(
            "extern fn pkgrs_sumo_ffi(v: Vec<i64>) -> i64\n{}",
            bits.replace("    pkgrs_sum_ffi(v)", "    pkgrs_sumo_ffi(v)")
        ),
    );
    let o = wj(&dir, &["test", "--interpret", "tests"]);
    let out = text(&o);
    assert!(
        !o.status.success()
            && out.contains("W0021")
            && out.contains("call to `extern fn pkgrs_sumo_ffi` (no host bridge provides it"),
        "{out}"
    );
}

/// A C library extern in a package that has an `ffi` module: no `ffi` defines `abs`, the C library serves it, and the
/// compiled build links it. Both loops run it (each fails on the mutated expectation) and nothing is reported.
#[cfg(unix)]
#[test]
fn a_c_library_extern_in_an_ffi_package_runs_interpreted_as_compiled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("pkgrs");
    ffi_package(&dir);
    let manifest = std::fs::read_to_string(dir.join("wj.toml")).unwrap();
    write(
        &dir.join("wj.toml"),
        &manifest.replace("ffi = [", "ffi = [\"abs\", "),
    );
    write(&dir.join("src/mod.wj"), "pub mod bits\npub mod clib\n");
    write(
        &dir.join("src/clib.wj"),
        "extern fn abs(x: i32) -> i32\n\npub fn magnitude(x: i32) -> i32 {\n    abs(x)\n}\n",
    );
    write(
        &dir.join("tests/clib_test.wj"),
        "use std::test\nuse crate::clib::magnitude\n\n@test\nfn abs_through_the_c_library() {\n    assert_eq(magnitude(-7), 7)\n}\n",
    );
    parity(
        &dir,
        "clib_test.wj",
        "assert_eq(magnitude(-7), 7)",
        "assert_eq(magnitude(-7), 8)",
        true,
    );
    let out = text(&wj(&dir, &["test", "--interpret", "tests"]));
    assert!(!out.contains("W0021"), "{out}");
}

/// Must fail: Rust in `ffi/` that does not parse stops the load and names the file (it would not compile either).
#[test]
fn an_ffi_file_that_does_not_parse_stops_the_load_naming_the_file() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("pkgrs");
    ffi_package(&dir);
    write(&dir.join("ffi/x.rs"), "pub fn broken( {\n");
    let o = wj(&dir, &["test", "--interpret", "tests"]);
    let out = text(&o);
    assert!(!o.status.success(), "{out}");
    assert!(
        out.contains("x.rs") && out.contains("does not parse as Rust"),
        "{out}"
    );
}

// ---- a Rust half that links a sibling Windjammer package: the edge is declared in wj.toml, never inferred ----

/// `sib`: a Windjammer package whose `ffi` module defines `sib_twice_ffi`.
fn sibling_package(dir: &Path) {
    write(
        &dir.join("wj.toml"),
        "[package]\nname = \"sib\"\nversion = \"0.1.0\"\n\n[lib]\n",
    );
    write(&dir.join("Cargo.toml"), "[package]\nname = \"sib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n");
    write(&dir.join("lib.rs"), "mod ffi;\ninclude!(\"gen/mod.rs\");\n");
    write(&dir.join("ffi/mod.rs"), "pub mod helper;\n");
    write(&dir.join("ffi/helper.rs"), "pub fn twice(x: i64) -> i64 {\n    x * 2\n}\n\n#[no_mangle]\npub extern \"C\" fn sib_twice_ffi(x: i64) -> i64 {\n    twice(x)\n}\n");
    write(&dir.join("src/mod.wj"), "pub mod twice\n");
    write(&dir.join("src/twice.wj"), "extern fn sib_twice_ffi(x: i64) -> i64\n\npub fn twice(x: i64) -> i64 {\n    sib_twice_ffi(x)\n}\n");
}

/// `app` links `sib` in its Cargo.toml (its Rust half calls `sib::ffi::helper::twice`); `declared` says whether its
/// wj.toml names the edge too.
fn linking_package(root: &Path, declared: bool) -> PathBuf {
    sibling_package(&root.join("sib"));
    let dir = root.join("app");
    let dep = if declared {
        "\n[dependencies]\nsib = { path = \"../sib\" }\n"
    } else {
        ""
    };
    write(&dir.join("wj.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n{dep}\n[capabilities]\nffi = [\"app_quad_ffi\", \"sib_twice_ffi\"]\n"));
    write(&dir.join("Cargo.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\nsib = { path = \"../sib\" }\n");
    write(&dir.join("lib.rs"), "mod ffi;\ninclude!(\"gen/mod.rs\");\n");
    write(&dir.join("ffi/mod.rs"), "pub mod quad;\n");
    write(&dir.join("ffi/quad.rs"), "#[no_mangle]\npub extern \"C\" fn app_quad_ffi(x: i64) -> i64 {\n    sib::ffi::helper::twice(sib::ffi::helper::twice(x))\n}\n");
    write(&dir.join("src/mod.wj"), "pub mod quad\n");
    write(&dir.join("src/quad.wj"), "extern fn app_quad_ffi(x: i64) -> i64\n\npub fn quad(x: i64) -> i64 {\n    app_quad_ffi(x)\n}\n");
    write(&dir.join("tests/quad_test.wj"), "use std::test\nuse crate::quad::quad\n\n@test\nfn quad_through_the_sibling() {\n    assert_eq(quad(5), 20)\n}\n");
    dir
}

#[test]
fn a_rust_half_reaches_a_declared_sibling_ffi_interpreted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = linking_package(tmp.path(), true);
    parity(
        &dir,
        "quad_test.wj",
        "assert_eq(quad(5), 20)",
        "assert_eq(quad(5), 21)",
        false,
    );
}

/// Must fail: the Cargo manifest links `sib` but `wj.toml` does not declare it. The diagnostic names the line to add.
#[test]
fn an_undeclared_sibling_edge_is_refused_with_the_line_to_add() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = linking_package(tmp.path(), false);
    let o = wj(&dir, &["test", "--interpret", "tests"]);
    let out = text(&o);
    assert!(!o.status.success(), "{out}");
    assert!(
        out.contains("WJ0221")
            && out.contains("does not declare it")
            && out.contains("sib = { path = \"../sib\" }"),
        "{out}"
    );
}

/// WJ0221 is the same refusal in every loop: `wj check` and `wj build` stop on the undeclared edge the interpreter stops on.
#[test]
fn an_undeclared_sibling_edge_is_refused_by_check_and_build_too() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = linking_package(tmp.path(), false);
    let check = wj(&dir, &["check"]);
    let c = text(&check);
    assert!(
        !check.status.success()
            && c.contains("WJ0221")
            && c.contains("sib = { path = \"../sib\" }"),
        "{c}"
    );
    let build = wj(
        &dir,
        &[
            "build",
            "src",
            "-o",
            "gen",
            "--library",
            "--module-file",
            "--no-cargo",
            "--no-generate-cargo-toml",
            "--no-lint",
        ],
    );
    let b = text(&build);
    assert!(
        !build.status.success()
            && b.contains("WJ0221")
            && b.contains("sib = { path = \"../sib\" }"),
        "{b}"
    );
}

/// Declared in `wj.toml` and linked in `[build-dependencies]` / `[target.*.dependencies]`: still the same edge (and the
/// undeclared one in those tables is refused, unit-tested in `package::cargo_edges`).
#[test]
fn a_declared_edge_linked_under_a_target_table_is_accepted_by_check() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = linking_package(tmp.path(), true);
    let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    write(
        &dir.join("Cargo.toml"),
        &cargo.replace("[dependencies]", "[target.'cfg(unix)'.dependencies]"),
    );
    let o = wj(&dir, &["check"]);
    let out = text(&o);
    assert!(!out.contains("WJ0221"), "{out}");
}

// ---- loader cases from the same downstream run ----

/// A test file names its own package by library name (`use money_lib::..`), as the compiled build
/// allows.
#[test]
fn a_test_names_its_own_package_by_library_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    let app = tmp.path().join("app");
    write(
        &app.join("wj.toml"),
        "[package]\nname = \"money-app\"\nversion = \"0.1.0\"\n\n[lib]\nname = \"money_lib\"\n",
    );
    write(&app.join("src/mod.wj"), "pub mod money\n");
    write(
        &app.join("src/money.wj"),
        "pub fn cents(d: int) -> int {\n    d * 100\n}\n",
    );
    write(&app.join("tests/money_test.wj"), "use std::test\nuse money_lib::money::cents\n\n@test\nfn cents_through_own_lib_name() {\n    assert_eq(cents(3), 300)\n}\n");
    parity(
        &app,
        "money_test.wj",
        "assert_eq(cents(3), 300)",
        "assert_eq(cents(3), 301)",
        false,
    );
}

/// A dependency without a library entry loads only the modules the program reaches: an unparseable
/// file nobody names (windjammer-ui's `visual_script_palette.wj`) cannot fail a test that never
/// uses it.
#[test]
fn an_unreached_dependency_file_does_not_fail_the_program() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dep = tmp.path().join("dep");
    write(
        &dep.join("wj.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    );
    write(
        &dep.join("src/parts/panel.wj"),
        "pub fn frames() -> int {\n    7\n}\n",
    );
    write(&dep.join("src/parts/orphan.wj"), "pub fn broken( -> {\n");
    let app = tmp.path().join("app");
    write(&app.join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n\n[dependencies]\ndep = { path = \"../dep\" }\n");
    write(&app.join("src/mod.wj"), "pub mod money\npub mod frames\n");
    write(
        &app.join("src/money.wj"),
        "pub fn cents(d: int) -> int {\n    d * 100\n}\n",
    );
    write(
        &app.join("src/frames.wj"),
        "use dep::parts::panel::frames\n\npub fn frame_total() -> int {\n    frames() + 1\n}\n",
    );
    write(
        &app.join("tests/app_test.wj"),
        "use std::test\nuse crate::money::cents\nuse crate::frames::frame_total\n\n@test\nfn cents_of_two_dollars() {\n    assert_eq(cents(2), 200)\n}\n\n@test\nfn frames_from_the_dependency() {\n    assert_eq(frame_total(), 8)\n}\n",
    );
    parity(
        &app,
        "app_test.wj",
        "assert_eq(frame_total(), 8)",
        "assert_eq(frame_total(), 9)",
        false,
    );
    // a reached file that does not parse is still an error, naming the dependency
    write(&dep.join("src/parts/panel.wj"), "pub fn frames( -> int {\n");
    let o = wj(&app, &["test", "--interpret", "tests"]);
    assert!(
        !o.status.success() && text(&o).contains("dependency `dep`"),
        "{}",
        text(&o)
    );
}

// ---- a Rust module function that takes `String` by value ----

fn owned_string_package(dir: &Path) {
    write(&dir.join("wj.toml"), "[package]\nname = \"own\"\nversion = \"0.1.0\"\n\n[lib]\n\n[capabilities]\nffi = [\"own\"]\n");
    write(&dir.join("Cargo.toml"), "[package]\nname = \"own\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n");
    write(
        &dir.join("lib.rs"),
        "pub mod shout_ffi;\ninclude!(\"gen/mod.rs\");\n",
    );
    write(
        &dir.join("shout_ffi.rs"),
        "pub fn shout(name: String) -> String {\n    format!(\"{name}!\")\n}\n",
    );
    write(&dir.join("src/mod.wj"), "pub mod loud\n");
    write(&dir.join("src/loud.wj"), "pub fn loud(s: string) -> string {\n    crate::shout_ffi::shout(s)\n}\n\npub fn lit() -> string {\n    crate::shout_ffi::shout(\"lit\")\n}\n");
    write(
        &dir.join("tests/loud_test.wj"),
        "use std::test\nuse crate::loud::{loud, lit}\n\n@test\nfn loud_through_rust() {\n    assert_eq(loud(\"hey\"), \"hey!\")\n    assert_eq(lit(), \"lit!\")\n}\n",
    );
}

/// The interpreter calls a package's Rust function whose parameter is an owned `String`.
#[test]
fn a_rust_fn_taking_string_by_value_runs_interpreted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("own");
    owned_string_package(&dir);
    parity(&dir, "loud_test.wj", "\"hey!\"", "\"hey?\"", false);
}

/// The compiled build passes the `&str` argument to the same `String` parameter (no rustc E0308).
#[test]
fn a_rust_fn_taking_string_by_value_compiles() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("own");
    owned_string_package(&dir);
    parity(&dir, "loud_test.wj", "\"hey!\"", "\"hey?\"", true);
}

// ---- a Rust half that names items of a sibling Windjammer package ----

/// `app` (a hybrid package) and a Windjammer-only package in directory `dir` (a path dependency):
/// `app`'s `ffi` builds a `Key`, which only the sibling's generated Rust defines, named `krate`
/// (the directory's name with `-` as `_`). `declared`: `app`'s Cargo.toml names the sibling's
/// `gen/` crate itself (what the compiled loop needs, where the host then takes the line from
/// Cargo.toml); otherwise only the Rust names it, and the host links the sibling.
fn sibling_items_package_in(root: &Path, dir: &str, krate: &str, declared: bool) -> PathBuf {
    write(
        &root.join(dir).join("wj.toml"),
        &format!("[package]\nname = \"{dir}\"\nversion = \"0.1.0\"\n"),
    );
    write(
        &root.join(dir).join("src/lib.wj"),
        "pub struct Key {\n    pub id: u32,\n}\n",
    );
    let app = root.join("app");
    let cargo_dep = if declared {
        format!("\n[dependencies]\n{krate} = {{ path = \"../{dir}/gen\" }}\n")
    } else {
        String::new()
    };
    write(
        &app.join("wj.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n\
        \n[dependencies]\n{dir} = {{ path = \"../{dir}\" }}\n\n[capabilities]\nffi = \
        [\"next_id\"]\n"
        ),
    );
    write(
        &app.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\
        edition = \"2021\"\n\n[lib]\npath = \"lib.rs\"\n{cargo_dep}"
        ),
    );
    write(&app.join("lib.rs"), "mod ffi;\ninclude!(\"gen/mod.rs\");\n");
    write(&app.join("ffi/mod.rs"), "pub mod store;\n");
    write(
        &app.join("ffi/store.rs"),
        &format!(
            "use {krate}::Key;\n\n#[no_mangle]\npub extern \"C\" \
        fn next_id(id: u32) -> u32 {{\n    let k = Key {{ id }};\n    k.id + 1\n}}\n"
        ),
    );
    write(&app.join("src/mod.wj"), "pub mod store\n");
    write(
        &app.join("src/store.wj"),
        &format!(
            "use {krate}::Key\n\nextern fn next_id(id: u32) -> \
        u32\n\npub fn bump(k: Key) -> Key {{\n    Key {{ id: next_id(k.id) }}\n}}\n"
        ),
    );
    write(
        &app.join("tests/store_test.wj"),
        &format!(
            "use std::test\nuse {krate}::Key\nuse \
        crate::store::bump\n\n@test\nfn bump_goes_through_the_rust_half() {{\n    \
            assert_eq(bump(Key {{ id: 4 }}).id, 5)\n}}\n"
        ),
    );
    app
}

/// The sibling's generated crate, where the compiled loop's Cargo.toml expects it.
fn build_sibling_gen(root: &Path, dir: &str) {
    let t = wj(
        &root.join(dir),
        &[
            "build",
            "src",
            "-o",
            "gen",
            "--library",
            "--no-cargo",
            "--no-lint",
        ],
    );
    assert!(
        t.status.success(),
        "building {dir}/gen failed\n{}",
        text(&t)
    );
}

/// `wj test --interpret` on the sibling fixture, then with the mutated expectation (which must
/// fail).
fn sibling_interpreted(dir: &str, krate: &str) {
    let tmp = tempfile::TempDir::new().unwrap();
    let app = sibling_items_package_in(tmp.path(), dir, krate, false);
    parity(
        &app,
        "store_test.wj",
        "assert_eq(bump(Key { id: 4 }).id, 5)",
        "assert_eq(bump(Key { id: 4 }).id, 6)",
        false,
    );
}

#[test]
fn a_rust_half_naming_a_sibling_packages_items_runs_interpreted() {
    sibling_interpreted("types", "types");
}

#[test]
fn a_rust_half_naming_a_hyphenated_sibling_packages_items_runs_interpreted() {
    sibling_interpreted("key-types", "key_types");
}

/// The compiled loop cannot build a hybrid package whose Cargo.toml does not name the sibling's
/// `gen/` crate, so the parity case declares it there (the sibling's `gen/` built first, as a
/// hybrid package's build does).
#[test]
fn a_rust_half_naming_a_sibling_packages_items_agrees_with_the_compiled_loop() {
    let tmp = tempfile::TempDir::new().unwrap();
    let app = sibling_items_package_in(tmp.path(), "types", "types", true);
    build_sibling_gen(tmp.path(), "types");
    parity(
        &app,
        "store_test.wj",
        "assert_eq(bump(Key { id: 4 }).id, 5)",
        "assert_eq(bump(Key { id: 4 }).id, 6)",
        true,
    );
}

/// `root` -> `mid` (a hybrid package whose Rust half names `leaf::Key`) -> `leaf`: `mid` is itself
/// a dependency.
fn nested_sibling_package(base: &Path) -> PathBuf {
    write(
        &base.join("leaf/wj.toml"),
        "[package]\nname = \"leaf\"\nversion = \"0.1.0\"\n",
    );
    write(
        &base.join("leaf/src/lib.wj"),
        "pub struct Key {\n    pub id: u32,\n}\n",
    );
    let mid = base.join("mid");
    write(
        &mid.join("wj.toml"),
        "[package]\nname = \"mid\"\nversion = \"0.1.0\"\n\n[lib]\n\n\
        [dependencies]\nleaf = { path = \"../leaf\" }\n\n[capabilities]\nffi = [\"next_id\"]\n",
    );
    write(
        &mid.join("Cargo.toml"),
        "[package]\nname = \"mid\"\nversion = \"0.1.0\"\nedition = \
        \"2021\"\n\n[lib]\npath = \"lib.rs\"\n",
    );
    write(&mid.join("lib.rs"), "mod ffi;\ninclude!(\"gen/mod.rs\");\n");
    write(&mid.join("ffi/mod.rs"), "pub mod store;\n");
    write(
        &mid.join("ffi/store.rs"),
        "use leaf::Key;\n\n#[no_mangle]\npub extern \"C\" fn \
        next_id(id: u32) -> u32 {\n    let k = Key { id };\n    k.id + 1\n}\n",
    );
    write(&mid.join("src/mod.wj"), "pub mod store\n");
    write(
        &mid.join("src/store.wj"),
        "use leaf::Key\n\nextern fn next_id(id: u32) -> u32\n\npub fn \
        bump_id(id: u32) -> u32 {\n    let k = Key { id: id }\n    next_id(k.id)\n}\n",
    );
    let root = base.join("root");
    write(
        &root.join("wj.toml"),
        "[package]\nname = \"root\"\nversion = \"0.1.0\"\n\n\
        [dependencies]\nmid = { path = \"../mid\" }\n\n[capabilities]\nffi = [\"next_id\"]\n\n\
        [capabilities.dependencies.mid]\nffi = [\"next_id\"]\n",
    );
    write(&root.join("src/main.wj"), "fn main() {}\n");
    write(
        &root.join("tests/bump_test.wj"),
        "use std::test\nuse mid::store::bump_id\n\n@test\nfn \
        bump_goes_through_the_middle_package() {\n    assert_eq(bump_id(4), 5)\n}\n",
    );
    root
}

#[test]
fn a_dependency_naming_its_own_sibling_runs_interpreted_without_writing_into_the_dependency() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = nested_sibling_package(tmp.path());
    let o = wj(&root, &["test", "--interpret", "tests"]);
    assert!(o.status.success(), "{}", text(&o));
    let mid = tmp.path().join("mid");
    assert!(
        !mid.join(".wj-cache").exists() && !mid.join("wj.lock").exists(),
        "mid was written into"
    );
    assert!(
        tmp.path().join("leaf/gen/Cargo.toml").is_file(),
        "leaf/gen was not generated"
    );
}
