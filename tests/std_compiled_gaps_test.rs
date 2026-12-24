//! Functions that `std/*.wj` declares and only the interpreter had: a program that calls one ran under
//! `wj run --interpret` and failed under `wj build` with WJ0002. `wj run --verify` runs the program in both
//! engines and fails when either cannot run it or their output differs.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

/// The output of `wj run --verify` on `program`.
fn verified(name: &str, program: &str) -> String {
    let dir = Scratch::new(name);
    let file = dir.join("prog.wj");
    std::fs::write(&file, program).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify"])
        .arg(&file)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.into_owned()
}

#[test]
fn strings_repeat_replacen_and_char_count_run_in_both_engines() {
    let program = r#"use std::strings

fn main() {
    let word = "héé"
    println("${strings.char_count(word)} ${strings.len(word)} ${strings.char_count("")}")
    println("[${strings.repeat(word, 3)}] [${strings.repeat(word, 0)}] [${strings::repeat("", 5)}]")
    println(strings.replacen("a-b-c-d", "-", "+", 2))
    println(strings.replacen("a-b", "-", "+", 0))
    println(strings.replacen("ab", "", "|", 2))
    println("${word}${strings.replacen(word, "é", "e", 9)}")
    let width = strings.char_count(word) + 1
    println(strings.repeat("=", width))
}
"#;
    assert_eq!(verified("strings", program), "3 5 0\n[hééhééhéé] [] []\na+b+c-d\na-b\n|a|b\nhééhee\n====\n");
}
