//! An example under a package's `examples/` runs interpreted against the package's own library
//! (`use <package>::f`), the same way the package's tests do. The package root comes from the nearest `wj.toml`,
//! so the folder name and the checkout location never matter.

use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn run(dir: &Path, file: &str) -> Output {
    Command::new(WJ)
        .args(["run", "--interpret", file])
        .current_dir(dir)
        .env_remove("WJ_CAPS")
        .env_remove("WJ_AGENT")
        .output()
        .unwrap()
}

fn fixture(dir: &Path, folder: &str, expected: &str) {
    write(
        &dir.join("wj.toml"),
        "[package]\nname = \"tiny-pkg\"\nversion = \"0.1.0\"\n\n[lib]\n",
    );
    write(
        &dir.join("src/lib.wj"),
        "pub mod shout\npub fn greet(name: string) -> string {\n    \"hi ${name}\"\n}\n",
    );
    write(
        &dir.join("src/shout.wj"),
        "pub fn loud(s: string) -> string {\n    \"${s}!\"\n}\n",
    );
    let body = format!(
        "use tiny_pkg::greet\nuse tiny_pkg::shout::loud\n\nfn main() {{\n    println(loud(greet(\"{expected}\")))\n}}\n"
    );
    write(&dir.join(folder).join("demo.wj"), &body);
}

#[test]
fn example_calls_the_packages_pub_fn_interpreted() {
    for folder in ["examples", "demos/nested"] {
        let tmp = tempfile::tempdir().unwrap();
        fixture(tmp.path(), folder, "world");
        let out = run(tmp.path(), &format!("{folder}/demo.wj"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("hi world!"),
            "{folder}: status {:?}\n{}\n{}",
            out.status.code(),
            stdout,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// No `wj.toml` above the script: nothing is mounted, the package name stays unresolved.
#[test]
fn script_without_a_manifest_mounts_no_package() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    write(
        &d.join("src/lib.wj"),
        "pub fn greet(name: string) -> string {\n    \"hi ${name}\"\n}\n",
    );
    write(
        &d.join("examples/demo.wj"),
        "use tiny_pkg::greet\n\nfn main() {\n    println(greet(\"x\"))\n}\n",
    );
    let out = run(d, "examples/demo.wj");
    assert!(
        !out.status.success(),
        "a script outside any package resolved a package\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// The nearest `wj.toml` wins: an example of an inner package sees the inner library, never the outer one.
#[test]
fn nearest_manifest_wins_over_an_outer_package() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fixture(d, "examples", "outer");
    let inner = d.join("vendor/inner");
    write(
        &inner.join("wj.toml"),
        "[package]\nname = \"inner-pkg\"\nversion = \"0.1.0\"\n\n[lib]\n",
    );
    write(
        &inner.join("src/lib.wj"),
        "pub fn who() -> string {\n    \"inner\"\n}\n",
    );
    write(
        &inner.join("examples/e.wj"),
        "use inner_pkg::who\n\nfn main() {\n    println(who())\n}\n",
    );
    let out = run(&inner, "examples/e.wj");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("inner"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    write(
        &inner.join("examples/f.wj"),
        "use tiny_pkg::greet\n\nfn main() {\n    println(greet(\"x\"))\n}\n",
    );
    assert!(
        !run(&inner, "examples/f.wj").status.success(),
        "the outer package leaked into the inner one"
    );
}

/// A script that never names the package does not parse the package: a syntax error in a library file is not its
/// problem. The same package's script that does name it reports the error.
#[test]
fn script_that_does_not_name_the_package_ignores_its_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fixture(d, "examples", "world");
    write(&d.join("src/shout.wj"), "pub fn loud( {{{\n");
    write(
        &d.join("examples/plain.wj"),
        "fn main() {\n    println(\"plain\")\n}\n",
    );
    let out = run(d, "examples/plain.wj");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("plain"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !run(d, "examples/demo.wj").status.success(),
        "a broken library file went unnoticed by a script that names the package"
    );
}

/// Flat layout (no `src/`): the project folder is the library root, and `examples/` is not part of the library, so
/// an example never mounts itself or its siblings as `examples::..` modules.
#[test]
fn flat_layout_examples_are_not_library_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    write(
        &d.join("wj.toml"),
        "[package]\nname = \"flat-pkg\"\nversion = \"0.1.0\"\n\n[lib]\n",
    );
    write(
        &d.join("lib.wj"),
        "pub fn greet(name: string) -> string {\n    \"hi ${name}\"\n}\n",
    );
    write(
        &d.join("examples/demo.wj"),
        "use flat_pkg::greet\n\nfn main() {\n    println(greet(\"flat\"))\n}\n",
    );
    write(&d.join("examples/other.wj"), "fn broken( {{{\n");
    let out = run(d, "examples/demo.wj");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("hi flat"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Every import form that names the package mounts it: a brace group (which the parser keeps as one path segment),
/// a brace group below one of its modules, and a renamed import.
#[test]
fn grouped_and_renamed_imports_mount_the_package() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fixture(d, "examples", "world");
    write(
        &d.join("src/lib.wj"),
        "pub mod shout\npub fn greet(name: string) -> string {\n    \"hi ${name}\"\n}\npub fn wave(s: string) -> string {\n    \"${s}~\"\n}\n",
    );
    let scripts = [
        (
            "braced.wj",
            "use tiny_pkg::{greet, wave}\n\nfn main() {\n    println(wave(greet(\"braced\")))\n}\n",
        ),
        (
            "nested_group.wj",
            "use tiny_pkg::shout::{loud}\n\nfn main() {\n    println(loud(\"nested\"))\n}\n",
        ),
        (
            "renamed.wj",
            "use tiny_pkg::greet as hello\n\nfn main() {\n    println(hello(\"renamed\"))\n}\n",
        ),
    ];
    for (file, body) in scripts {
        write(&d.join("examples").join(file), body);
    }
    for (file, expected) in [
        ("braced.wj", "hi braced~"),
        ("nested_group.wj", "nested!"),
        ("renamed.wj", "hi renamed"),
    ] {
        let out = run(d, &format!("examples/{file}"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains(expected),
            "{file}: status {:?}\n{}\n{}",
            out.status.code(),
            stdout,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
