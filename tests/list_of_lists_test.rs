//! Lists of different lengths written in place, compiled as they run interpreted.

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

/// A loop over them, each handed to a function, as reported.
#[test]
fn a_loop_over_lists_of_different_lengths() {
    both_engines_print(
        "n46",
        r##"fn total(args: Vec<string>) -> int { args.len() as int }

fn main() {
    for args in [["1", "2", "3"], ["4"], []] { println("${total(args)}") }
}
"##,
        "3\n1\n0\n",
    );
}

/// In a `let`, in tuples and options, one level deeper, as a method's receiver, and with equal lengths.
#[test]
fn every_place_for_a_list_of_lists() {
    both_engines_print(
        "l1",
        r##"fn total(args: Vec<string>) -> int { args.len() as int }
fn sum(m: Vec<Vec<float>>) -> float { m[0][0] + m[1][1] }

fn main() {
    let a = [[1, 2], [3], []]
    for r in a { println("${r.len()}") }
    for r in [[1.0, 2.0], [3.0, 4.0]] { println("${r.len()}") }
    for (n, r) in [("a", [1, 2]), ("b", [3])] { println("${n} ${r.len()}") }
    for t in [("x", 1), ("y", 2)] { println("${t.0}${t.1}") }
    for s in ["p", "q"] { println(s) }
    for row in [[[1], [2, 3]], [[4]]] { for c in row { println("${c.len()}") } }
    println("${sum([[1.0, 2.0], [3.0, 4.0]])}")
    println("${total(["a", "b"])}")
    for args in [["1", "2"], ["4", "5"]] { println("${total(args)}") }
    let n = [["a"], ["b", "c"]].len()
    println("${n}")
    for o in [Some([1, 2]), Some([3]), None] { match o { Some(v) => println("${v.len()}"), None => println("-") } }
}
"##,
        "2\n1\n0\n2\n2\na 2\nb 1\nx1\ny2\np\nq\n1\n2\n1\n5\n2\n2\n2\n2\n2\n1\n-\n",
    );
}
