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

/// Run `main` with `wj run <backend> --no-lint <flags> main.wj` in a fresh directory; `env` is set on `wj run` itself.
fn run_backend(
    backend: &str,
    main: &str,
    flags: &[&str],
    env: &[(&str, &str)],
) -> (tempfile::TempDir, bool, String) {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), main).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wj"));
    cmd.args(["run", backend, "--no-lint"])
        .args(flags)
        .arg("main.wj")
        .current_dir(tmp.path());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("wj run");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (tmp, out.status.success(), text)
}

/// `WJ_TOOLCHAIN_EXE` is the launcher's, not the program's: a program granted `env.write=*` and `process=wj` cannot
/// re-point `wj` at another binary by setting it (the name is computed, so the compiled build leaves the check to run
/// time). The decoy would write a marker file; it must never run, under either backend.
#[cfg(unix)]
#[test]
fn a_program_cannot_re_point_wj_through_wj_toolchain_exe() {
    use std::os::unix::fs::PermissionsExt;
    for backend in ["--interpret", "--compiled"] {
        let decoy_dir = tempfile::TempDir::new().unwrap();
        let marker = decoy_dir.path().join("decoy_ran");
        let decoy = decoy_dir.path().join("decoy.sh");
        std::fs::write(
            &decoy,
            format!("#!/bin/sh\necho decoy\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&decoy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let main = MAIN.replace(
            "fn main() {\n",
            &format!("use std::env\n\nfn main() {{\n    let part = \"EXE\"\n    env::set(\"WJ_TOOLCHAIN_${{part}}\", \"{}\")\n", decoy.display()),
        );
        let (_tmp, ok, text) = run_backend(
            backend,
            &main,
            &["--allow", "process=wj", "--allow", "env.write=*"],
            &[],
        );
        assert!(!marker.exists(), "{backend}: the decoy ran\n{text}");
        assert!(
            !ok && !text.contains("\ndecoy\n")
                && text.contains("WJ_TOOLCHAIN_EXE is reserved for the wj toolchain"),
            "{backend}: {text}"
        );
    }
}

/// Program code never sees `WJ_TOOLCHAIN_EXE`, even when the shell that started `wj run` set one: it reads as unset under
/// either backend, and `spawn("wj")` afterwards still runs the toolchain the runtime captured.
#[test]
fn reading_wj_toolchain_exe_from_a_program_returns_nothing() {
    let main = MAIN.replace(
        "fn main() {\n",
        "use std::env\n\nfn main() {\n    match env::get(\"WJ_TOOLCHAIN_EXE\") {\n        Some(v) => println(\"seen: ${v}\"),\n        None => println(\"unset\"),\n    }\n",
    );
    for backend in ["--interpret", "--compiled"] {
        let (_tmp, ok, text) = run_backend(
            backend,
            &main,
            &["--allow", "process=wj", "--allow", "env.read=*"],
            &[("WJ_TOOLCHAIN_EXE", "/outer/shell/value")],
        );
        assert!(
            ok && text.contains("unset") && !text.contains("seen: "),
            "{backend}: {text}"
        );
        assert!(
            text.contains("line: wj ") && text.contains("exit 0"),
            "{backend}: {text}"
        );
    }
}
