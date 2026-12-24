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

//! The build caches behind `wj build` and `wj run --compiled` (review findings 3, 4, 5, 14): a lint error is never
//! cached as success, the dependency `gen/` freshness check sees every input, paths compare as the files they name,
//! and concurrent runs sharing a dependency do not corrupt each other.

#[path = "common/toml_path.rs"]
mod toml_path;
use toml_path::toml_path;

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// An error-level lint (W0002, `.unwrap()`) in code that compiles.
const LINT_ERROR: &str = "pub fn broken() -> int {\n    let o: Option<int> = Some(1)\n    o.unwrap()\n}\n";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn toml(name: &str, lib: bool, deps: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n{}\n[dependencies]\n{deps}", if lib { "\n[lib]\n" } else { "" })
}

fn wj(args: &[&str], cwd: &Path) -> (bool, String) {
    let o = Command::new(WJ).args(args).current_dir(cwd).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// `core` (library) and `app` (uses `core::answer`); `core_path` is how app's `wj.toml` names the library.
fn project(t: &Path, core_path: &str, core_src: &str) {
    write(t, "core/wj.toml", &toml("core", true, ""));
    write(t, "core/src/mod.wj", "pub mod answer\npub use answer::answer\n");
    write(t, "core/src/answer.wj", core_src);
    write(t, "app/wj.toml", &toml("app", false, &format!("core = {{ path = {} }}\n", toml_path(Path::new(core_path)))));
    write(t, "app/src/main.wj", "use core::answer\n\nfn main() {\n    println(\"${answer()}\")\n}\n");
}

const ANSWER: &str = "pub fn answer() -> int {\n    42\n}\n";

/// Give a file an mtime from long ago: a copy that preserves times, or a checkout of an older revision.
fn set_old(p: &Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
    fs::File::options().write(true).open(p).unwrap().set_modified(old).unwrap();
}

fn built_count(out: &str) -> usize {
    out.matches("Building dependency").count()
}

#[test]
fn a_failed_lint_fails_the_next_build_too() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    write(t, "p/wj.toml", &toml("p", true, ""));
    write(t, "p/src/mod.wj", "pub mod a\npub mod b\n");
    write(t, "p/src/a.wj", LINT_ERROR);
    write(t, "p/src/b.wj", "pub fn fine() -> int {\n    1\n}\n");
    let first = wj(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("p"));
    assert!(!first.0, "the lint error must fail the first build:\n{}", first.1);
    let second = wj(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("p"));
    assert!(!second.0, "no edit fixed the lint: the second build must fail too:\n{}", second.1);
}

#[test]
fn wj_build_refuses_a_dependency_lint_that_wj_run_only_warned_about() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    project(t, "../core", &format!("{ANSWER}{LINT_ERROR}"));
    // what `wj run --compiled` does for each dependency: a build with lint errors as warnings
    let warned = Command::new(WJ)
        .args(["build", "src", "--no-cargo", "-o", "gen"])
        .env("WJ_RUN_LINTS_WARN", "1")
        .current_dir(t.join("core"))
        .output()
        .unwrap();
    assert!(warned.status.success(), "{}", String::from_utf8_lossy(&warned.stderr));
    // `wj build` does not lint a dependency (on a fresh checkout it derives the crate from the sources); it must not
    // link the crate that was generated with lint errors downgraded either
    let build = wj(&["build", "src", "--no-cargo", "-o", "gen"], &t.join("app"));
    assert!(build.0, "{}", build.1);
    let manifest = fs::read_to_string(t.join("app/gen/Cargo.toml")).unwrap();
    let gen = fs::canonicalize(t.join("core/gen")).unwrap();
    let links_gen = manifest
        .split("path = \"")
        .skip(1)
        .filter_map(|r| r.split('"').next())
        .any(|p| fs::canonicalize(p).is_ok_and(|c| c == gen));
    assert!(!links_gen, "a strict build linked the lint-downgraded core/gen:\n{manifest}");
}

#[test]
fn an_edit_that_leaves_the_manifest_unchanged_rebuilds_once_then_hits_the_cache() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    project(t, "../core", ANSWER);
    let app = t.join("app");
    assert_eq!(built_count(&wj(&["run", "--compiled", "src/main.wj"], &app).1), 1);
    write(t, "core/src/answer.wj", "pub fn answer() -> int {\n    43\n}\n");
    let edited = wj(&["run", "--compiled", "src/main.wj"], &app);
    assert!(edited.1.contains("43") && built_count(&edited.1) == 1, "{}", edited.1);
    let again = wj(&["run", "--compiled", "src/main.wj"], &app);
    assert_eq!(built_count(&again.1), 0, "nothing changed since the last run: the dependency must be skipped:\n{}", again.1);
    // the compiled result is the interpreter's
    let interp = wj(&["run", "src/main.wj"], &app);
    assert!(interp.1.contains("43") && again.1.contains("43"), "{}\n{}", interp.1, again.1);
}

#[test]
fn deleting_a_dependency_source_or_editing_its_manifest_rebuilds_it() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    project(t, "../core", ANSWER);
    write(t, "core/src/old.wj", "pub fn old() -> int {\n    1\n}\n");
    write(t, "core/src/mod.wj", "pub mod answer\npub mod old\npub use answer::answer\n");
    let app = t.join("app");
    wj(&["run", "--compiled", "src/main.wj"], &app);
    assert_eq!(built_count(&wj(&["run", "--compiled", "src/main.wj"], &app).1), 0);
    fs::remove_file(t.join("core/src/old.wj")).unwrap();
    write(t, "core/src/mod.wj", "pub mod answer\npub use answer::answer\n");
    // sources restored with old mtimes (`tar`, `rsync -t`): only the file list says the dependency changed
    set_old(&t.join("core/src/mod.wj"));
    let after_delete = wj(&["run", "--compiled", "src/main.wj"], &app);
    assert_eq!(built_count(&after_delete.1), 1, "{}", after_delete.1);
    assert!(!fs::read_to_string(t.join("core/gen/src/mod.rs")).unwrap_or_default().contains("old"), "gen/ still exports the deleted module");
    // the dependency's own wj.toml is an input
    wj(&["run", "--compiled", "src/main.wj"], &app);
    write(t, "core/wj.toml", &format!("{}# edited\n", toml("core", true, "")));
    set_old(&t.join("core/wj.toml"));
    assert_eq!(built_count(&wj(&["run", "--compiled", "src/main.wj"], &app).1), 1);
}

#[test]
fn an_absolute_or_symlinked_dependency_path_still_hits_the_cache() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    let real = t.join("real");
    fs::create_dir_all(&real).unwrap();
    let link = t.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    #[cfg(not(unix))]
    return;
    // `core` itself depends on `leaf`, named by the absolute path through the symlink: its generated manifest
    // then holds a spelling of the path that is not the canonical one
    write(&real, "leaf/wj.toml", &toml("leaf", true, ""));
    write(&real, "leaf/src/mod.wj", "pub fn one() -> int {\n    1\n}\n");
    write(&real, "core/wj.toml", &toml("core", true, &format!("leaf = {{ path = {} }}\n", toml_path(&link.join("leaf")))));
    write(&real, "core/src/mod.wj", "pub mod answer\npub use answer::answer\n");
    write(&real, "core/src/answer.wj", "use leaf::one\n\npub fn answer() -> int {\n    one() + 41\n}\n");
    write(&real, "app/wj.toml", &toml("app", false, "core = { path = \"../core\" }\n"));
    write(&real, "app/src/main.wj", "use core::answer\n\nfn main() {\n    println(\"${answer()}\")\n}\n");
    let app = real.join("app");
    let first = wj(&["run", "--compiled", "src/main.wj"], &app);
    assert!(first.1.contains("42"), "{}", first.1);
    let second = wj(&["run", "--compiled", "src/main.wj"], &app);
    assert_eq!(built_count(&second.1), 0, "the second run must skip leaf and core:\n{}", second.1);
}

#[test]
fn two_runs_of_applications_sharing_a_dependency_both_succeed() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    project(t, "../core", ANSWER);
    write(t, "app2/wj.toml", &toml("app2", false, "core = { path = \"../core\" }\n"));
    write(t, "app2/src/main.wj", "use core::answer\n\nfn main() {\n    println(\"${answer() + 1}\")\n}\n");
    let spawn = |dir: &str| {
        let dir = t.join(dir);
        std::thread::spawn(move || wj(&["run", "--compiled", "src/main.wj"], &dir))
    };
    let (a, b) = (spawn("app"), spawn("app2"));
    let (a, b) = (a.join().unwrap(), b.join().unwrap());
    assert!(a.0 && a.1.contains("42"), "{}", a.1);
    assert!(b.0 && b.1.contains("43"), "{}", b.1);
}
