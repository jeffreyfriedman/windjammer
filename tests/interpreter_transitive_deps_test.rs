//! A dependency's own path dependencies resolve in the interpreter exactly as in the compiled build: one
//! `package::graph::package_graph` walk, every `path` relative to the `wj.toml` that declares it. A call into a
//! module that the calling package's own manifest does not declare is refused at load as "module `X` not resolved", naming the
//! dependency chain and the manifest to fix, instead of failing at the call as an interpreter gap.
//! The passing three-level layout (app -> dep-a -> dep-b, non-sibling directories) is the parity fixture
//! `tests/interpreter_projects/dep_transitive_path`, run interpreted and compiled.

#[path = "common/toml_path.rs"]
mod toml_path;
use toml_path::toml_path;

use std::path::Path;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn manifest(name: &str, lib: bool, deps: &[(&str, &str)]) -> String {
    let mut s = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n");
    if lib {
        s.push_str("[lib]\n\n");
    }
    s.push_str("[dependencies]\n");
    for (n, p) in deps {
        s.push_str(&format!("{n} = {{ path = {} }}\n", toml_path(Path::new(p))));
    }
    s
}

const DEP_A: &str = "pub fn total(n: int) -> int {\n    dep_b::scale(n) + 1\n}\n";
const DEP_B: &str = "pub fn scale(n: int) -> int {\n    n * 10\n}\n";
const MAIN: &str = "fn main() {\n    println(\"${dep_a::total(4)}\")\n}\n";
const TEST: &str = "@test\nfn test_chain() {\n    assert_eq(dep_a::total(2), 21)\n}\n";

/// app -> dep-a (`libs/dep_a`); dep-a declares `dep_b_decl` for dep-b, or nothing when `None`.
fn chain(root: &Path, dep_b_decl: Option<&str>) {
    write(root, "app/wj.toml", &manifest("app", false, &[("dep-a", "../libs/dep_a")]));
    write(root, "app/src/main.wj", MAIN);
    write(root, "app/t/chain_test.wj", TEST);
    let a_deps: Vec<(&str, &str)> = dep_b_decl.map(|p| vec![("dep-b", p)]).unwrap_or_default();
    write(root, "libs/dep_a/wj.toml", &manifest("dep-a", true, &a_deps));
    write(root, "libs/dep_a/src/lib.wj", DEP_A);
    write(root, "vendor/dep_b/wj.toml", &manifest("dep-b", true, &[]));
    write(root, "vendor/dep_b/src/lib.wj", DEP_B);
}

fn wj(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(WJ).args(args).current_dir(dir).env_remove("WJ_AGENT").stdin(Stdio::null()).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn transitive_path_dep_resolves_in_run_and_test() {
    let d = tempfile::tempdir().unwrap();
    chain(d.path(), Some("../../vendor/dep_b"));
    let app = d.path().join("app");
    let (ok, out, err) = wj(&app, &["run", "--interpret"]);
    assert!(ok && out == "41\n", "run: stdout {out:?}\nstderr:\n{err}");
    let (ok, out, err) = wj(&app, &["test", "--interpret", "t"]);
    assert!(ok, "test: stdout:\n{out}\nstderr:\n{err}");
}

/// Resolution is relative to dep-a's own manifest, never to the working directory: run from elsewhere.
#[test]
fn transitive_path_resolves_against_the_declaring_manifest_not_the_cwd() {
    let d = tempfile::tempdir().unwrap();
    chain(d.path(), Some("../../vendor/dep_b"));
    let main = d.path().join("app/src/main.wj");
    let (ok, out, err) = wj(d.path(), &["run", "--interpret", main.to_str().unwrap()]);
    assert!(ok && out == "41\n", "stdout {out:?}\nstderr:\n{err}");
}

#[test]
fn undeclared_transitive_module_is_not_resolved_with_its_chain() {
    let d = tempfile::tempdir().unwrap();
    chain(d.path(), None);
    let app = d.path().join("app");
    for args in [&["run", "--interpret"][..], &["test", "--interpret", "t"][..]] {
        let (ok, out, err) = wj(&app, args);
        let all = format!("{out}{err}");
        assert!(!ok, "{args:?} should fail:\n{all}");
        assert!(all.contains("module `dep_b` not resolved"), "{args:?}:\n{all}");
        assert!(all.contains("dependency chain: app -> dep-a"), "{args:?}:\n{all}");
        assert!(all.contains("dep_a/wj.toml does not declare it"), "{args:?}:\n{all}");
        assert!(all.contains("lib.wj:2"), "{args:?} names the call site:\n{all}");
        assert!(!all.contains("not implemented by the interpreter"), "{args:?}:\n{all}");
    }
}

#[test]
fn declared_transitive_path_that_does_not_exist_names_the_resolved_directory() {
    let d = tempfile::tempdir().unwrap();
    chain(d.path(), Some("../dep_b"));
    let (ok, out, err) = wj(&d.path().join("app"), &["run", "--interpret"]);
    let all = format!("{out}{err}");
    assert!(!ok, "{all}");
    assert!(all.contains("module `dep_b` not resolved"), "{all}");
    assert!(all.contains("with path `../dep_b`"), "{all}");
    assert!(all.contains("relative to that wj.toml) and does not exist"), "{all}");
}

/// One crate name for two packages cannot be mounted side by side: refused, naming both, never one picked silently.
#[test]
fn one_crate_name_for_two_packages_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "app/wj.toml", &manifest("app", false, &[("dep-a", "../libs/dep_a"), ("util", "../u1")]));
    write(r, "app/src/main.wj", "fn main() {\n    println(\"${util::id()} ${dep_a::id()}\")\n}\n");
    write(r, "libs/dep_a/wj.toml", &manifest("dep-a", true, &[("util", "../../u2")]));
    write(r, "libs/dep_a/src/lib.wj", "pub fn id() -> int {\n    util::id()\n}\n");
    write(r, "u1/wj.toml", &manifest("util", true, &[]));
    write(r, "u1/src/lib.wj", "pub fn id() -> int {\n    1\n}\n");
    write(r, "u2/wj.toml", &manifest("util", true, &[]));
    write(r, "u2/src/lib.wj", "pub fn id() -> int {\n    2\n}\n");
    let (ok, out, err) = wj(&r.join("app"), &["run", "--interpret"]);
    let all = format!("{out}{err}");
    assert!(!ok, "{all}");
    assert!(all.contains("dependency `util` names two packages"), "{all}");
    assert!(all.contains("u1") && all.contains("u2"), "{all}");
}

/// A diamond (app and dep-a both reach dep-b, under different names and spellings of its path) mounts dep-b once
/// per name and runs.
#[test]
fn one_package_under_two_names_is_mounted_under_both() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "app/wj.toml", &manifest("app", false, &[("dep-a", "../libs/dep_a"), ("bee", "../libs/../vendor/dep_b")]));
    write(r, "app/src/main.wj", "fn main() {\n    println(\"${dep_a::total(1)} ${bee::scale(2)}\")\n}\n");
    write(r, "libs/dep_a/wj.toml", &manifest("dep-a", true, &[("dep-b", "../../vendor/dep_b")]));
    write(r, "libs/dep_a/src/lib.wj", DEP_A);
    write(r, "vendor/dep_b/wj.toml", &manifest("dep-b", true, &[]));
    write(r, "vendor/dep_b/src/lib.wj", DEP_B);
    let (ok, out, err) = wj(&r.join("app"), &["run", "--interpret"]);
    assert!(ok && out == "11 20\n", "stdout {out:?}\nstderr:\n{err}");
}

/// Each package resolves modules from its OWN manifest, as its compiled crate links only what it declares: dep-a
/// calling `dep_b::scale` is refused even though the app declares dep-b and mounts it for the app's own calls.
#[test]
fn module_declared_only_by_another_package_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "app/wj.toml", &manifest("app", false, &[("dep-a", "../libs/dep_a"), ("dep-b", "../vendor/dep_b")]));
    write(r, "app/src/main.wj", "fn main() {\n    println(\"${dep_a::total(4)} ${dep_b::scale(1)}\")\n}\n");
    write(r, "app/t/chain_test.wj", TEST);
    write(r, "libs/dep_a/wj.toml", &manifest("dep-a", true, &[]));
    write(r, "libs/dep_a/src/lib.wj", DEP_A);
    write(r, "vendor/dep_b/wj.toml", &manifest("dep-b", true, &[]));
    write(r, "vendor/dep_b/src/lib.wj", DEP_B);
    let app = r.join("app");
    for args in [&["run", "--interpret"][..], &["test", "--interpret", "t"][..]] {
        let (ok, out, err) = wj(&app, args);
        let all = format!("{out}{err}");
        assert!(!ok, "{args:?} should fail:\n{all}");
        assert!(all.contains("module `dep_b` not resolved: `dep-a` calls `dep_b::scale`"), "{args:?}:\n{all}");
        assert!(all.contains("dependency chain: app -> dep-a"), "{args:?}:\n{all}");
        assert!(all.contains("dep_a/wj.toml does not declare it"), "{args:?}:\n{all}");
    }
}

/// A module is std only when the interpreter's std registers functions under that module root: an undeclared
/// module whose call path ends in a std function name (`stats::max`) is not std and is refused.
#[test]
fn undeclared_module_is_not_std_by_its_function_name() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "app/wj.toml", &manifest("app", false, &[("dep-a", "../libs/dep_a")]));
    write(r, "app/src/main.wj", MAIN);
    write(r, "libs/dep_a/wj.toml", &manifest("dep-a", true, &[]));
    write(r, "libs/dep_a/src/lib.wj", "pub fn total(n: int) -> int {\n    stats::max(n, 3)\n}\n");
    let (ok, out, err) = wj(&r.join("app"), &["run", "--interpret"]);
    let all = format!("{out}{err}");
    assert!(!ok, "{all}");
    assert!(all.contains("module `stats` not resolved: `dep-a` calls `stats::max`"), "{all}");
}

/// The std modules are the first segments of the registered function paths (`fs` of `fs::read`), recorded at
/// registration: an inner segment of a path (`tcp` of `net::tcp::connect`), its function name or a bare function
/// (`max`) is not a module.
#[test]
fn std_modules_are_the_registered_module_roots() {
    use windjammer::interpreter::{builtins::Registry, value::Value};
    let mut r = Registry::default();
    r.func("net::tcp::connect", |_, _| Ok(Value::Unit));
    r.func("max", |_, _| Ok(Value::Unit));
    assert!(r.provides_module("net"));
    for not_a_root in ["tcp", "connect", "max", "dep_b"] {
        assert!(!r.provides_module(not_a_root), "`{not_a_root}` is not the root of a registered path");
    }
    let std = Registry::standard();
    assert!(std.provides_module("fs") && std.provides_module("thread") && !std.provides_module("dep_b"));
}
