#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! `wj run --interpret` on a project with a `file://` git dependency. The interpreter finds the project root through
//! `canonicalize`, which on Windows is the verbatim `\\?\C:\...` form; git for Windows does not read that form (a
//! `--git-dir` with it finds no repository), so the cache of the dependency was reported as belonging to another url.
//! The paths this test builds are plain (`Scratch`), so the verbatim root arises inside `wj`, as it does for a user.

#[path = "common/scratch.rs"]
mod scratch;

#[path = "common/plain_paths.rs"]
mod plain_paths;

use plain_paths::file_url;
use scratch::Scratch;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").current_dir(dir).args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn write(root: &Path, rel: &str, s: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

#[test]
fn run_interpret_resolves_a_git_dependency_from_a_verbatim_root() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipped: git is not installed");
        return;
    }
    let s = Scratch::new("git-verbatim-root");
    let lib = s.join("gitlib");
    write(&lib, "wj.toml", "[package]\nname = \"leaky\"\nversion = \"0.1.0\"\nedition = \"2025\"\n");
    write(&lib, "src/lib.wj", "pub fn answer() -> int {\n    42\n}\n");
    git(&lib, &["init", "-q"]);
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "one"]);
    let app = s.join("app1");
    write(&app, "wj.toml", &format!("[package]\nname = \"app1\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[dependencies]\nleaky = {{ git = \"{}\" }}\n", file_url(&lib)));
    write(&app, "src/main.wj", "use leaky::answer\n\nfn main() {\n    println(\"${answer()}\")\n}\n");

    let o = Command::new(WJ).args(["run", "--interpret", "--no-lint"]).current_dir(&app).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "wj run --interpret failed:\n{out}{err}");
    assert_eq!(out.trim(), "42", "{err}");
}
