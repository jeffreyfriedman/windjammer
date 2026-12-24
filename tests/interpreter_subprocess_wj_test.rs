//! `std::subprocess::spawn("wj", args)` under the interpreter runs the compiler that is running the program (a child of
//! the same build), so the grant `--allow process=wj` works where no `wj` is on the PATH. Without the grant it is denied.

use std::process::Command;

const MAIN: &str = "use std::subprocess\n\nfn main() {\n    match subprocess::spawn(\"wj\", [\"--version\"]) {\n        Ok(h) => {\n            match subprocess::read_line(h) {\n                Ok(l) => println(\"line: ${l}\"),\n                Err(e) => println(\"read err: ${e}\"),\n            }\n            match subprocess::wait(h) {\n                Ok(c) => println(\"exit ${c}\"),\n                Err(e) => println(\"wait err: ${e}\"),\n            }\n        },\n        Err(e) => println(\"spawn err: ${e}\"),\n    }\n}\n";

fn run(allow: &[&str]) -> (bool, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), MAIN).unwrap();
    let empty = tmp.path().join("empty_path");
    std::fs::create_dir_all(&empty).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--interpret", "--no-lint"])
        .args(allow)
        .arg("main.wj")
        .env("PATH", &empty)
        .current_dir(tmp.path())
        .output()
        .expect("wj run");
    (out.status.success(), format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn a_wj_child_runs_without_wj_on_the_path_when_process_wj_is_allowed() {
    let (ok, text) = run(&["--allow", "process=wj"]);
    assert!(ok, "{text}");
    assert!(text.contains("line: wj ") && text.contains("exit 0"), "{text}");
}

#[test]
fn a_wj_child_is_denied_without_the_grant() {
    let (ok, text) = run(&[]);
    assert!(!ok && text.contains("capability denied: process(wj)"), "{text}");
}

#[test]
fn argv_reaches_the_wj_child() {
    // `--help` is passed to the child as its argument: the child's usage text comes back, not its version line
    let main = MAIN.replace("[\"--version\"]", "[\"--help\"]");
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), main).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--interpret", "--no-lint", "--allow", "process=wj", "main.wj"])
        .env("PATH", tmp.path().join("empty_path"))
        .current_dir(tmp.path())
        .output()
        .expect("wj run");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success() && text.contains("line: ") && !text.contains("line: wj 0."), "{text}");
}

/// The compiled program resolves `wj` the same way: the running toolchain (`WJ_TOOLCHAIN_EXE`, set by `wj run`), not a
/// `wj` the PATH holds. A decoy `wj` first on the PATH would print `decoy`.
#[cfg(unix)]
#[test]
fn the_compiled_program_spawns_the_running_toolchain_not_a_wj_on_the_path() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), MAIN).unwrap();
    let decoys = tmp.path().join("decoys");
    std::fs::create_dir_all(&decoys).unwrap();
    std::fs::write(decoys.join("wj"), "#!/bin/sh\necho decoy\n").unwrap();
    std::fs::set_permissions(decoys.join("wj"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", decoys.display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--compiled", "--no-lint", "--allow", "process=wj", "main.wj"])
        .env("PATH", path)
        .current_dir(tmp.path())
        .output()
        .expect("wj run");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("line: wj ") && !text.contains("decoy"), "{text}");
}
