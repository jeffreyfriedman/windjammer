//! Seven modules that each glob-import all the ones before them, and a test file that globs the last: `wj test` answered
//! no name in 30 s, because each glob's first name was looked up through the module's other globs, once per route
//! The command runs in a child process with a hard limit, so a return of it fails instead of hanging.

#[path = "common/conformance/exec.rs"]
mod exec;
use std::process::Command;
use std::time::Duration;

// measured: 0.1 s; before the resolver kept its answers it was still running after 30 s
const LIMIT: Duration = Duration::from_secs(10);

#[test]
fn seven_modules_that_glob_each_other_are_checked_and_tested_in_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let write = |file: String, text: String| std::fs::write(dir.path().join(file), text).expect("write");
    write("wj.toml".into(), "[package]\nname = \"cyc\"\nversion = \"0.1.0\"\n".into());
    for k in 1..=7 {
        let globs: String = (1..k).map(|j| format!("use m{j}::*\n")).collect();
        write(format!("m{k}.wj"), format!("{globs}pub fn f{k}() -> int {{ {k} }}\n"));
    }
    write("z_test.wj".into(), "use m7::*\n@test\nfn test_one() {\n    assert_eq(f7(), 7)\n}\n".into());

    let run = exec::run_with_timeout(
        Command::new(env!("CARGO_BIN_EXE_wj"))
            .args(["test", "--interpret", "--filter", "test_one", "."])
            .current_dir(dir.path()),
        LIMIT,
    );
    assert!(!run.timed_out, "still running after {LIMIT:?}");
    assert!(run.code == 0 && run.stdout.contains("1 passed"), "exit {}\n{}\n{}", run.code, run.stdout, run.stderr);
}
