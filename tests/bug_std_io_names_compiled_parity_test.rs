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
))]

//! t-a708f5: the `std::io` free functions the interpreter now runs (`print`, `println`, `eprint`, `eprintln`, `stdout`,
//! `stderr`, `write_str`, `write_all`, `flush`, `is_terminal`, `read_all`, `read_lines`) give the same stdout, stderr
//! and exit code as the compiled build of the same program, the oracle (ADR-0038 ladder 2). `buf_reader` and `buf_writer`
//! take a `File`, which is not an interpreter value, so they are compiled-only (`COMPILED_ONLY` in
//! std_interpreter_agreement_test.rs).

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"
use std::io

fn main() {
    io::print("a")
    io::println("b")
    io::eprint("c")
    io::eprintln("d")
    io::write_str(io::stdout(), "hi ")
    io::write_all(io::stdout(), [111, 107, 10])
    io::flush(io::stdout())
    io::write_str(io::stderr(), "warn\n")
    io::flush(io::stderr())
    println("tty=${io::is_terminal()}")
    let lines = io::read_lines(io::stdin().lock())
    println("${lines.len()} ${lines[0]} ${lines[1]}")
    let rest = io::read_all(io::stdin()) ?? []
    println("rest=${rest.len()}")
}
"#;

fn run_with_stdin(mut cmd: Command, stdin: &str) -> (i32, String, String) {
    let mut c = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

#[test]
fn io_free_functions_agree_interpreted_and_compiled() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("main.wj");
    fs::write(&src, PROGRAM).unwrap();
    let interp = |input: &str| {
        let mut c = Command::new(WJ);
        c.args(["run", "--interpret", "--no-lint"]).arg(&src).current_dir(tmp.path());
        run_with_stdin(c, input)
    };
    // LF and CRLF input: both runtimes strip the line ending the same way
    let inputs = ["x\ny\nz\n", "x\r\ny\r\n"];
    let wants: Vec<_> = inputs.iter().map(|i| interp(i)).collect();
    for w in &wants {
        assert_eq!(w.0, 0, "interpreted run failed: {}", w.2);
    }

    let out = tmp.path().join("build");
    let build = Command::new(WJ).args(["build", "--no-lint"]).arg(&src).arg("--output").arg(&out).output().expect("wj build");
    assert!(build.status.success(), "compiled build failed:\n{}", String::from_utf8_lossy(&build.stderr));
    for (input, want) in inputs.iter().zip(&wants) {
        let mut compiled = Command::new("cargo");
        // rustc warnings are not program output: compare what the program wrote
        compiled.current_dir(&out).env("RUSTFLAGS", "-A warnings").args(["run", "--quiet"]);
        let got = run_with_stdin(compiled, input);
        assert_eq!(&got, want, "compiled and interpreted runs differ for input {input:?} (exit, stdout, stderr)");
    }
}
