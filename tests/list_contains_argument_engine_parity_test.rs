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

//! `list.contains(x)` on a `Vec<string>` compiles to a search of the elements. The argument used to be written inside
//! the search's own closure, `|m| *m == *x`: a variable named `m` was compared with itself (always true), an argument
//! that calls a function ran once per element, and `n.to_string()` lost its conversion. Each program runs
//! in both engines (`wj run --verify`), which must print the same expected lines.

use std::fs;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn both_engines_print(program: &str, expected: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("main.wj");
    fs::write(&src, program).unwrap();
    let out = Command::new(WJ)
        .args(["run", "--verify", "--no-lint"])
        .arg(&src)
        .current_dir(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "the engines disagree or the compiled build failed:\n{stdout}\n{stderr}");
    assert_eq!(stdout, expected, "{stderr}");
}

#[test]
fn the_answer_does_not_depend_on_the_name_of_the_variable() {
    both_engines_print(
        r#"
fn missing(have: Vec<string>, want: Vec<string>) -> int {
    let mut n = 0
    for m in want {
        if !have.contains(m) { n = n + 1 }
    }
    n
}

fn by_other_names(have: Vec<string>, e: string, needle: string) -> string {
    "${have.contains(e)} ${have.contains(needle)}"
}

fn main() {
    println("${missing(["a", "b"], ["b", "c", "d"])}")
    println(by_other_names(["a", "b"], "a", "z"))
    let have: Vec<string> = ["a", "xm"]
    let m = "m"
    println("${have.contains("x${m}")} ${have.contains(m)}")
}
"#,
        "2\ntrue false\ntrue false\n",
    );
}

#[test]
fn a_field_of_a_variable_named_like_the_element_is_that_field() {
    both_engines_print(
        r#"
struct Mark { socket: string }

fn seen(have: Vec<string>, m: Mark) -> bool { have.contains("r/${m.socket}") }

fn main() {
    println("${seen(["r/a"], Mark { socket: "a" })} ${seen(["r/a"], Mark { socket: "b" })}")
}
"#,
        "true false\n",
    );
}

#[test]
fn the_argument_is_evaluated_once_whatever_the_length_of_the_list() {
    both_engines_print(
        r#"
fn next(name: string) -> string {
    println("called for ${name}")
    "b"
}

fn main() {
    let three: Vec<string> = ["a", "b", "c"]
    let none: Vec<string> = Vec::new()
    println("${three.contains(next("three"))}")
    println("${none.contains(next("none"))}")
}
"#,
        "called for three\ntrue\ncalled for none\nfalse\n",
    );
}

#[test]
fn a_number_made_into_text_a_sum_a_slice_and_a_list_literal_work_like_any_other() {
    both_engines_print(
        r#"
fn main() {
    let have: Vec<string> = ["1", "2", "v2", "ab"]
    let n = 2
    let a = "a"
    let b = "b"
    println("${have.contains(n.to_string())} ${have.contains((n + 1).to_string())}")
    println("${have.contains("v" + n.to_string())} ${have.contains(a + b)}")
    let m = "m"
    println("${["m", "n"].contains(m)} ${["p"].contains(m)}")
    let word = "ab2"
    println("${have.contains(word[0..2])} ${have.contains(word[0..1])} ${have.contains("AB".to_lowercase())}")
}
"#,
        "true false\ntrue true\ntrue false\ntrue false true\n",
    );
}
