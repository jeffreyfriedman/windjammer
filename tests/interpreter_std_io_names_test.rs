//! The `windjammer_runtime::io` free functions a compiled `use std::io` program calls (`print`, `println`, `eprint`,
//! `eprintln`, `stdout`, `stderr`, `write_str`, `write_all`, `flush`, `is_terminal`, `read_all`, `read_lines`) run in the
//! interpreter with the output the compiled build gives: t-a708f5. `buf_reader` and `buf_writer` take a `File`, which is
//! not an interpreter value, so they are compiled-only (`COMPILED_ONLY` in std_interpreter_agreement_test.rs).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::io::Write;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(name: &str, body: &str, stdin: &str) -> (i32, String, String) {
    let (code, out, err) = run_bytes(name, body, stdin);
    (code, String::from_utf8(out).unwrap(), err)
}

fn run_bytes(name: &str, body: &str, stdin: &str) -> (i32, Vec<u8>, String) {
    let scratch = Scratch::new(&format!("io-names-{name}"));
    let p = scratch.join("main.wj");
    std::fs::write(&p, format!("use std::io\n\nfn main() {{\n{body}\n}}\n")).unwrap();
    let mut c = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint"])
        .arg(&p)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (
        o.status.code().unwrap_or(-1),
        o.stdout,
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

#[test]
fn print_functions_split_stdout_and_stderr() {
    let (code, out, err) = run("print", "    io::print(\"a\")\n    io::println(\"b\")\n    io::eprint(\"c\")\n    io::eprintln(\"d\")", "");
    assert_eq!((code, out.as_str(), err.as_str()), (0, "ab\n", "cd\n"));
}

#[test]
fn write_functions_take_the_stream_handles() {
    // each call takes the handle by value and `Stdout` has no clone, so a compiled program asks for it each time
    let body = "    io::write_str(io::stdout(), \"hi \")\n    io::write_all(io::stdout(), [111, 107, 10])\n    io::flush(io::stdout())\n    io::write_str(io::stderr(), \"warn\\n\")\n    io::flush(io::stderr())";
    let (code, out, err) = run("write", body, "");
    assert_eq!((code, out.as_str(), err.as_str()), (0, "hi ok\n", "warn\n"));
}

#[test]
fn write_all_writes_bytes_that_are_not_text_unchanged() {
    let body = "    io::write_all(io::stdout(), [255, 254, 10])";
    let (code, out, err) = run_bytes("bytes", body, "");
    assert_eq!((code, out), (0, vec![255, 254, 10]), "{err}");
}

#[test]
fn write_all_rejects_values_that_are_not_bytes() {
    for (name, v) in [("high", "300"), ("neg", "-1")] {
        let body = format!("    io::write_all(io::stdout(), [65, {v}])");
        let (code, out, err) = run_bytes(name, &body, "");
        assert_ne!(code, 0, "{v} must be rejected");
        assert!(out.is_empty(), "nothing is written before the check: {out:?}");
        assert!(err.contains("0..=255") && err.contains(v), "{err}");
    }
}

#[test]
fn read_functions_read_standard_input() {
    let (code, out, err) = run(
        "lines",
        "    let ls = io::read_lines(io::stdin().lock())\n    println(\"${ls.len()} ${ls[0]} ${ls[1]}\")",
        "x\ny\nz\n",
    );
    assert_eq!((code, out.as_str()), (0, "3 x y\n"), "{err}");
    let (code, out, err) = run(
        "all",
        "    let b = io::read_all(io::stdin()).unwrap()\n    println(\"${b.len()}\")",
        "abc\n",
    );
    assert_eq!((code, out.as_str()), (0, "4\n"), "{err}");
}

#[test]
fn is_terminal_is_false_when_piped() {
    let (code, out, err) = run("tty", "    println(\"${io::is_terminal()}\")", "");
    assert_eq!((code, out.as_str()), (0, "false\n"), "{err}");
}

#[test]
fn read_lines_needs_a_buffered_reader_as_the_compiled_build_does() {
    let (code, out, err) = run(
        "unbuffered",
        "    println(\"${io::read_lines(io::stdin()).len()}\")",
        "x\n",
    );
    assert_ne!(code, 0, "{out}");
    assert!(err.contains("io::stdin().lock()"), "{err}");
}
