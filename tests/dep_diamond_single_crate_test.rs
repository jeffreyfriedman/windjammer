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

//! A package two dependents share (a diamond) is one crate in a compiled build: packages are generated
//! dependencies first, and every dependent's manifest links the shared package's one generated crate.
//! Run parity: `tests/interpreter_projects/dep_diamond_shared_core`.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn package(root: &Path, name: &str, lib: bool, deps: &[&str]) {
    let lib = if lib { "\n[lib]\n" } else { "" };
    let deps: String = deps.iter().map(|d| format!("{d} = {{ path = \"../{d}\" }}\n")).collect();
    write(root, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n{lib}\n[dependencies]\n{deps}"));
}

fn wj(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(WJ).args(args).current_dir(cwd).output().unwrap()
}

fn wj_ok(args: &[&str], cwd: &Path) {
    let out = wj(args, cwd);
    assert!(out.status.success(), "wj {args:?} failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn build_order_puts_a_shared_dependency_before_its_dependents_once() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let pkg = |name: &str, deps: &[&str]| {
        let lines: String = deps.iter().map(|x| format!("{x} = {{ path = \"../{x}\" }}\n")).collect();
        write(r, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{lines}"));
        write(r, &format!("{name}/src/mod.wj"), "pub fn f() -> int { 1 }\n");
    };
    // `adapter` sorts before `zcore`, which it depends on; `app` names both; `umbrella` reaches `zcore` again.
    pkg("zcore", &[]);
    pkg("adapter", &["zcore"]);
    pkg("umbrella", &["adapter", "zcore"]);
    pkg("app", &["adapter", "zcore", "umbrella"]);
    let order = windjammer::package::graph::build_order(&r.join("app")).unwrap();
    let names: Vec<&str> = order.iter().map(|s| s.node.name.as_str()).collect();
    assert_eq!(names, ["zcore", "adapter", "umbrella"]);
    // one spelling per package, however it was reached (`app/../zcore`, `app/../adapter/../zcore`)
    let zcore = fs::canonicalize(r.join("zcore")).unwrap();
    assert_eq!((&order[0].dir, &order[1].depends_on, &order[2].depends_on[1]), (&zcore, &vec![zcore.clone()], &zcore));
    assert!(order[0].depends_on.is_empty());
    // a cycle is an error naming a package, never a hang
    pkg("zcore", &["adapter"]);
    assert!(windjammer::package::graph::build_order(&r.join("app")).unwrap_err().contains("dependency cycle"));
}


/// A dependency built on its own before the package it shares with the application had a generated crate links
/// a copy derived from that package's sources. `wj run --compiled` must end with one crate per package, whatever
/// was built first: here the adapter's stale manifest is rewritten to link `shape_core/gen`.
#[test]
fn diamond_links_one_crate_of_the_shared_package_after_a_standalone_dependency_build() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "shape_core", true, &[]);
    write(t, "shape_core/src/mod.wj", "pub mod api\npub use api::Shape\npub use api::Bag\n");
    write(
        t,
        "shape_core/src/api.wj",
        "pub trait Shape {\n    fn sides(&self) -> int\n}\n\npub struct Bag {\n    pub items: Vec<Box<dyn Shape>>,\n}\n\nimpl Bag {\n    pub fn new() -> Bag {\n        Bag { items: Vec::new() }\n    }\n\n    pub fn add(self, s: Box<dyn Shape>) {\n        self.items.push(s)\n    }\n\n    pub fn len(self) -> usize {\n        self.items.len()\n    }\n}\n",
    );
    package(t, "circle_impl", true, &["shape_core"]);
    write(t, "circle_impl/src/mod.wj", "pub mod circle\npub use circle::Circle\n");
    write(t, "circle_impl/src/circle.wj", "use shape_core::Shape\n\npub struct Circle {}\n\nimpl Shape for Circle {\n    fn sides(self) -> int {\n        0\n    }\n}\n");
    package(t, "app", false, &["shape_core", "circle_impl"]);
    write(t, "app/src/main.wj", "use shape_core::Bag\nuse circle_impl::Circle\n\nfn main() {\n    let mut bag = Bag::new()\n    bag.add(Box::new(Circle {}))\n    println(\"${bag.len()}\")\n}\n");

    // The adapter alone, first: `shape_core/gen` does not exist yet, so its manifest links the derived copy.
    wj_ok(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("circle_impl"));
    let stale = fs::read_to_string(t.join("circle_impl/gen/Cargo.toml")).unwrap();
    assert!(stale.contains("path-deps") && !t.join("shape_core/gen").exists(), "precondition: the adapter links a derived copy:\n{stale}");

    let run = wj(&["run", "--compiled", "src/main.wj"], &t.join("app"));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n", "stderr:\n{}", String::from_utf8_lossy(&run.stderr));
    let shared = fs::canonicalize(t.join("shape_core/gen")).unwrap();
    let text = fs::read_to_string(t.join("circle_impl/gen/Cargo.toml")).unwrap();
    let line = text.lines().find(|l| l.starts_with("shape_core")).unwrap_or_else(|| panic!("no shape_core dependency:\n{text}"));
    let dir = line.split("path = \"").nth(1).and_then(|r| r.split('"').next()).unwrap();
    assert_eq!(fs::canonicalize(dir).unwrap(), shared, "the adapter must link the one generated crate of the shared package");
}
