//! The pieces of a text (`text.split(..)`, `text.lines()`), compiled as they run interpreted. A pattern built on the spot
//! (`text.split("<${tag}>")`) lives as long as the pieces that borrow it, and pieces bound by a `let` are an iterator.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;

fn run(d: &Scratch, engine: &str) -> (String, Option<i32>) {
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", engine, "--no-lint", "main.wj"])
        .current_dir(&**d)
        .env_remove("WJ_AGENT")
        .env_remove("WJ_ERROR_FORMAT")
        .env_remove("WJ_PROGRESS")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    (format!("{}{}", String::from_utf8_lossy(&o.stdout), if o.status.success() { "" } else { &err }), o.status.code())
}

fn both_engines_print(name: &str, main: &str, expected: &str) {
    let d = Scratch::new(name);
    std::fs::write(d.join("main.wj"), main).unwrap();
    for engine in ["--interpret", "--compiled"] {
        assert_eq!(run(&d, engine), (expected.to_string(), Some(0)), "{name} {engine}");
    }
}

#[test]
fn a_text_split_by_an_interpolated_pattern() {
    both_engines_print(
        "split-interpolated",
        r#"
fn count(text: string, tag: string) -> int {
    (text.split("<${tag}>").count() as int) - 1
}

fn main() {
    let seen = "a<b>c<b>dd"
    let tag = "b"
    println("${count(seen, tag)} ${seen.split("<${tag}>").count()}")
    for piece in seen.split("<${tag}>") {
        println(piece)
    }
    let pieces: Vec<string> = seen.split("<${tag}>").collect()
    println("${pieces.len()} ${pieces[2]}")
    let lengths = seen.split("<${tag}>").map(|p| p.len()).sum::<int>()
    println("${lengths}")
    let first = seen.split("<${tag}>").next().unwrap_or("none")
    println(first)
}
"#,
        "2 3\na\nc\ndd\n3 dd\n4\na\n",
    );
}

/// Bound by a `let`, the pieces outlive the statement the pattern was built in.
#[test]
fn a_bound_split_outlives_the_pattern_it_was_built_with() {
    both_engines_print(
        "split-bound",
        r#"
fn main() {
    let seen = "a<b>c<b>dd"
    let tag = "b"
    let mut pieces = seen.split("<${tag}>")
    println(pieces.next().unwrap_or("none"))
    println("${pieces.count()}")
    let upper = seen.split("<${tag}>").map(|p| p.to_uppercase())
    for u in upper {
        println(u)
    }
    let lines = "one\ntwo".lines()
    println("${lines.count()}")
    let words = "x y z".split_whitespace()
    println("${words.count()}")
}
"#,
        "a\n2\nA\nC\nDD\n2\n3\n",
    );
}
