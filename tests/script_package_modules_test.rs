#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! A script kept anywhere in a package, outside its source directory (`tools/review.wj`, `jobs/nightly/run.wj`), imports
//! the package's modules with `use crate::name::...`. `wj run --interpret` and `wj build <script>` look the modules
//! up by one rule (`module_system::project::script_module_roots`: beside the script, then the package directory of the
//! nearest `wj.toml`, then its source directory), so the compiled program prints what the interpreted one prints.
//! Before, the compiled build looked beside the script only, said "Success!" and emitted a crate rustc rejected
//! (E0432 unresolved import `crate::util`).

use std::path::Path;
use std::process::{Command, Output};

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn wj(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .current_dir(dir)
        .env("WJ_CARGO_TARGET_ROOT", dir.join(".cache"))
        .output()
        .unwrap()
}

/// What the interpreter prints for `script`.
fn interpreted(dir: &Path, script: &str) -> String {
    let o = wj(dir, &["run", "--interpret", script]);
    assert!(o.status.success(), "interpreted run of {script} failed:\n{}", text(&o));
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// What the compiled program prints: `wj build <script>` to Rust, then rustc on the emitted crate root.
fn compiled(dir: &Path, script: &str) -> String {
    let b = wj(dir, &["build", script, "--no-cargo", "-o", "out"]);
    assert!(b.status.success(), "wj build {script} failed:\n{}", text(&b));
    let stem = Path::new(script).file_stem().unwrap().to_string_lossy().to_string();
    let entry = dir.join("out").join(format!("{stem}.rs"));
    assert!(entry.is_file(), "no {stem}.rs in out/:\n{}", text(&b));
    let exe = dir.join(format!("prog{}", std::env::consts::EXE_SUFFIX));
    let rc = Command::new("rustc")
        .args(["--edition", "2021", "--crate-type", "bin", "-A", "warnings", "-o"])
        .arg(&exe)
        .arg(&entry)
        .output()
        .unwrap();
    assert!(
        rc.status.success(),
        "the crate `wj build {script}` generated does not compile:\n{}\n--- {stem}.rs\n{}",
        text(&rc),
        std::fs::read_to_string(&entry).unwrap()
    );
    let run = Command::new(&exe).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    String::from_utf8_lossy(&run.stdout).to_string()
}

fn package(dir: &Path) {
    write(dir, "wj.toml", "[package]\nname = \"toolroot\"\nversion = \"0.1.0\"\nedition = \"2025\"\n");
    write(dir, "src/lib.wj", "pub mod util\npub mod domain\n");
    write(dir, "src/util.wj", "use crate::domain::scale::Scale\n\npub fn twice(x: int) -> int {\n    let s = Scale { by: 2 }\n    x * s.by\n}\n");
    write(dir, "src/domain/mod.wj", "pub mod scale\n");
    write(dir, "src/domain/scale.wj", "pub struct Scale {\n    pub by: int,\n}\n");
}

const SCRIPT: &str = "use crate::util::twice\n\nfn main() {\n    println(\"${twice(21)}\")\n}\n";

/// The reported case: `tools/t.wj` with `use crate::util::twice`, the module in the package's source directory.
#[test]
fn script_outside_the_source_dir_compiles_to_what_it_interprets_to() {
    let d = tempfile::tempdir().unwrap();
    package(d.path());
    write(d.path(), "tools/t.wj", SCRIPT);
    let i = interpreted(d.path(), "tools/t.wj");
    assert_eq!(i, "42\n");
    assert_eq!(compiled(d.path(), "tools/t.wj"), i);
    // `domain` is named by `util` only, not by the script: the entry declares every module the build generates
    let entry = std::fs::read_to_string(d.path().join("out/t.rs")).unwrap();
    assert!(entry.contains("mod util;") && entry.contains("mod domain;"), "{entry}");
    // the package's modules are generated next to the entry, at their path inside the package's module tree
    let out = d.path().join("out");
    assert!(out.join("util.rs").is_file() && out.join("domain/mod.rs").is_file() && out.join("domain/scale.rs").is_file());
    assert!(!out.join("src").exists(), "a module was generated under the source directory's name");
}

/// The rule is the manifest's position, not a folder name: the same script two directories deep under any name.
#[test]
fn the_script_folder_name_and_depth_do_not_matter() {
    let d = tempfile::tempdir().unwrap();
    package(d.path());
    write(d.path(), "jobs/nightly/render.wj", SCRIPT);
    let i = interpreted(d.path(), "jobs/nightly/render.wj");
    assert_eq!(i, "42\n");
    assert_eq!(compiled(d.path(), "jobs/nightly/render.wj"), i);
}

/// `use crate::util` (the module itself) and a module kept in the package directory, beside the manifest.
#[test]
fn whole_module_import_and_a_module_beside_the_manifest() {
    let d = tempfile::tempdir().unwrap();
    package(d.path());
    write(d.path(), "extra.wj", "pub fn three() -> int {\n    3\n}\n");
    write(d.path(), "tools/sum.wj", "use crate::util\nuse crate::extra::three\n\nfn main() {\n    println(\"${util::twice(three())}\")\n}\n");
    let i = interpreted(d.path(), "tools/sum.wj");
    assert_eq!(i, "6\n");
    assert_eq!(compiled(d.path(), "tools/sum.wj"), i);
}

/// A module beside the script comes first, compiled as interpreted: the script's own directory is looked up before
/// the package.
#[test]
fn a_module_beside_the_script_comes_before_the_package_module_of_that_name() {
    let d = tempfile::tempdir().unwrap();
    package(d.path());
    write(d.path(), "tools/util.wj", "pub fn twice(x: int) -> int {\n    x + 1000\n}\n");
    write(d.path(), "tools/t.wj", SCRIPT);
    let i = interpreted(d.path(), "tools/t.wj");
    assert_eq!(i, "1021\n");
    assert_eq!(compiled(d.path(), "tools/t.wj"), i);
}

/// The lookup rule itself: a script reaches its package; a crate root (`main.wj`, a declared `[[bin]]`) owns its directory.
#[test]
fn roots_a_script_reaches_its_package_and_a_crate_root_owns_its_directory() {
    use windjammer::module_system::project;
    let d = tempfile::tempdir().unwrap();
    let r = d.path().canonicalize().unwrap();
    write(&r, "wj.toml", "[package]\nname = \"app\"\n\n[[bin]]\nname = \"srv\"\npath = \"server/run.wj\"\n");
    write(&r, "src/util.wj", "");
    write(&r, "server/run.wj", "fn main() {}\n");
    write(&r, "anywhere/deep/job.wj", "fn main() {}\n");
    write(&r, "anywhere/deep/main.wj", "fn main() {}\n");
    write(&r, "top.wj", "fn main() {}\n");
    let script = r.join("anywhere/deep/job.wj");
    assert!(!project::is_crate_root_entry(&script));
    assert_eq!(project::script_module_roots(&script), vec![r.join("anywhere/deep"), r.clone(), r.join("src")]);
    assert_eq!(project::entry_module_roots(&script), project::script_module_roots(&script));
    // a script in the package directory itself: that directory once
    assert_eq!(project::entry_module_roots(&r.join("top.wj")), vec![r.clone(), r.join("src")]);
    // `main.wj` and a declared `[[bin]]` are crate roots: their own directory only
    assert_eq!(project::entry_module_roots(&r.join("anywhere/deep/main.wj")), vec![r.join("anywhere/deep")]);
    assert_eq!(project::entry_module_roots(&r.join("server/run.wj")), vec![r.join("server")]);
    assert_eq!(project::module_file_in(&r.join("src"), "util"), Some(r.join("src/util.wj")));
    // outside any package a script has its own directory only
    let loose = tempfile::tempdir().unwrap();
    let l = loose.path().canonicalize().unwrap();
    write(&l, "x/s.wj", "fn main() {}\n");
    assert_eq!(project::entry_module_roots(&l.join("x/s.wj")), vec![l.join("x")]);
}

/// Package modules that name each other (`use crate::b` in a, `use crate::a` in b) are collected once each. Before,
/// collecting a module's `use crate::` modules re-entered the module being collected and `wj build` overflowed its stack.
#[test]
fn script_with_mutually_importing_package_modules_builds_without_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "wj.toml", "[package]\nname = \"cyc\"\nversion = \"0.1.0\"\n");
    write(d, "src/a.wj", "use crate::b::two\npub fn one() -> i64 { 1 }\npub fn via_b() -> i64 { two() }\n");
    write(d, "src/b.wj", "use crate::a::one\npub fn two() -> i64 { 2 }\npub fn via_a() -> i64 { one() }\n");
    write(d, "tools/run.wj", "use crate::a::via_b\nfn main() { println(\"{}\", via_b()) }\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", "--no-cargo", "tools/run.wj"])
        .current_dir(d)
        .env("WJ_CARGO_TARGET_ROOT", d.join(".cache"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
            assert!(!err.contains("overflowed its stack"), "stack overflow: {err}");
            assert!(status.success() || !err.contains("overflow"), "{err}");
            return;
        }
        if start.elapsed() > std::time::Duration::from_secs(30) {
            let _ = child.kill();
            panic!("wj build did not finish in 30 s (unbounded recursion over module imports)");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A module reached only through another module's braced import (`use crate::a::buf::{push2, chk}`) is compiled in
/// the same build, so its parameter ownership (`push2` mutates its `Vec<u8>`, `chk` takes an owned `String`) is known
/// when the importing module is generated. The braced path is one parser segment (`crate::a::buf::{..}`): it named no
/// module, so `a` was never generated, the caller saw default signatures and passed `g.clone()` / `"ratio"`.
fn braced_import_package(dir: &Path, glb_use: &str, main_use: &str) {
    write(dir, "wj.toml", "[package]\nname = \"braced\"\nversion = \"0.1.0\"\n");
    write(dir, "src/lib.wj", "pub mod a\npub mod b\n");
    write(dir, "src/a/mod.wj", "pub mod buf\n");
    write(dir, "src/a/buf.wj", "pub fn push2(edit buf: Vec<u8>, v: int) {\n    buf.push((v & 255) as u8)\n}\npub fn chk(name: string, v: float) -> string {\n    name + \"x\"\n}\n");
    write(dir, "src/b/mod.wj", "pub mod glb\n");
    write(
        dir,
        "src/b/glb.wj",
        &format!("{glb_use}\npub fn enc() -> Vec<u8> {{\n    let mut g: Vec<u8> = []\n    push2(edit g, 7)\n    let s = chk(\"ratio\", 1.0)\n    g\n}}\n"),
    );
    write(dir, "src/main.wj", &format!("{main_use}\nfn main() {{\n    println(\"{{}}\", enc().len())\n}}\n"));
}

#[test]
fn module_reached_only_through_a_braced_import_is_compiled_with_its_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    braced_import_package(d, "use crate::a::buf::{push2, chk}", "use crate::b::glb::enc");
    assert_eq!(interpreted(d, "src/main.wj").trim(), "1");
    assert_eq!(compiled(d, "src/main.wj").trim(), "1");
}

#[test]
fn the_entry_braced_import_names_its_module_too() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    braced_import_package(d, "use crate::a::buf::push2\nuse crate::a::buf::chk", "use crate::b::glb::{enc}");
    assert_eq!(interpreted(d, "src/main.wj").trim(), "1");
    assert_eq!(compiled(d, "src/main.wj").trim(), "1");
}

/// Sibling modules are generated callee first: `caller` is declared before `callee` in `util/mod.wj`, and imports it,
/// so its call must see `callee`'s `edit` parameter and owned `String` (`push2(&mut g, ..)`, `chk("ratio".to_string())`).
#[test]
fn a_module_declared_before_the_module_it_imports_is_generated_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "wj.toml", "[package]\nname = \"order\"\nversion = \"0.1.0\"\n");
    write(d, "src/util/mod.wj", "pub mod caller\npub mod callee\n");
    write(d, "src/util/callee.wj", "pub fn push2(edit buf: Vec<u8>, v: int) {\n    buf.push((v & 255) as u8)\n}\npub fn chk(name: string, v: float) -> string {\n    name + \"x\"\n}\n");
    write(d, "src/util/caller.wj", "use crate::util::callee::push2\nuse crate::util::callee::chk\npub fn enc() -> Vec<u8> {\n    let mut g: Vec<u8> = []\n    push2(edit g, 7)\n    let s = chk(\"ratio\", 1.0)\n    g\n}\n");
    write(d, "src/main.wj", "use crate::util::caller::enc\nfn main() {\n    println(\"{}\", enc().len())\n}\n");
    assert_eq!(interpreted(d, "src/main.wj").trim(), "1");
    assert_eq!(compiled(d, "src/main.wj").trim(), "1");
}
