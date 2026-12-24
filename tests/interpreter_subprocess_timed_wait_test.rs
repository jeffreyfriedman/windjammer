//! `std::subprocess::try_wait` and `wait_timeout` under the interpreter: a child that never exits is reported as still
//! running (`None`) and the program goes on, a child that exits gives its code. `wait` still blocks to the exit.

use std::process::Command;

const MAIN: &str = "use std::subprocess\n\nfn main() {\n    let h = subprocess::spawn(\"cat\", []).unwrap()\n    match subprocess::try_wait(h) {\n        Ok(Some(c)) => println(\"early ${c}\"),\n        Ok(None) => println(\"running\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n    match subprocess::wait_timeout(h, 200) {\n        Ok(Some(c)) => println(\"exited ${c}\"),\n        Ok(None) => println(\"timed out\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n    subprocess::kill(h).unwrap()\n    match subprocess::wait_timeout(h, 5000) {\n        Ok(Some(_)) => println(\"gone\"),\n        Ok(None) => println(\"still running\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n    subprocess::close(h).unwrap()\n}\n";

fn run_with(engine: &str) {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), MAIN).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", engine, "--no-lint", "--allow", "process=cat", "main.wj"])
        .current_dir(tmp.path())
        .output()
        .expect("wj run");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let got: Vec<&str> = stdout.lines().collect();
    assert_eq!(got, ["running", "timed out", "gone"], "{text}");
}

#[test]
fn a_child_that_never_exits_times_out_and_can_be_killed() {
    run_with("--interpret");
}

/// The compiled program (the runtime crate's `subprocess`) gives the same answers.
#[test]
fn the_compiled_path_agrees() {
    run_with("--compiled");
}
