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
//! A number with no written type takes the type of the value it meets: `let mut t = 0` then `t += row.v` counts at the
//! width of `v`, wherever `v` is declared. No number is cut to fit a guess: every value here is above the `i32` range, so
//! a cut one prints something else than the interpreter does. Where no width can be found the build is refused.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn build(dir: &Path, out: &Path) {
    let b = Command::new(WJ).arg("build").arg(dir).arg("-o").arg(out).args(["--no-cargo", "--no-lint"]).output().expect("wj build");
    assert!(b.status.success(), "wj build failed:\n{}", String::from_utf8_lossy(&b.stderr));
}

/// Runs `files` (a `main.wj` and its modules) in the interpreter and compiled, and expects `expected` from both.
fn both(files: &[(&str, &str)], expected: &str) {
    let tmp = TempDir::new().unwrap();
    let (dir, out) = (tmp.path().join("p"), tmp.path().join("out"));
    fs::create_dir_all(&dir).unwrap();
    for (name, body) in files {
        fs::write(dir.join(name), body).unwrap();
    }
    let o = Command::new(WJ).args(["run", "--interpret", "--no-lint"]).arg(dir.join("main.wj")).output().expect("wj run --interpret");
    assert!(o.status.success(), "interpreter failed:\n{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(String::from_utf8_lossy(&o.stdout), expected, "interpreted");

    build(&dir, &out);
    let main_rs = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    let bin = tmp.path().join("prog");
    let c = Command::new("rustc").arg(out.join("main.rs")).arg("-o").arg(&bin).args(["--edition", "2021", "-A", "warnings"]).output().expect("rustc");
    assert!(c.status.success(), "generated Rust does not compile:\n{}\n{main_rs}", String::from_utf8_lossy(&c.stderr));
    let r = Command::new(&bin).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&r.stdout), expected, "compiled\n{main_rs}");
}

#[test]
fn a_counter_takes_the_width_of_a_field_however_it_is_reached() {
    both(
        &[(
            "main.wj",
            r#"type Amount = int

struct Row { v: int, a: Amount }
struct Boxed<T> { v: T }
enum Slot<T> { Full(T), Empty }
enum Rule { Any, Within { most: int } }

const BIG: int = 5000000000

fn sum_alias(r: Row) {
    let mut t = 0
    t += r.a
    println("${t}")
}
fn sum_box(b: Box<Row>) {
    let mut t = 0
    t += b.v
    println("${t}")
}
fn sum_generic(b: Boxed<int>) {
    let mut t = 0
    t += b.v
    println("${t}")
}
fn sum_rows(rows: Vec<Row>) {
    let mut t = 0
    for r in rows {
        t += r.v
    }
    println("${t}")
}
fn sum_slot(s: Slot<int>) {
    let mut t = 0
    match s {
        Slot::Full(n) => { t += n }
        Slot::Empty => {}
    }
    println("${t}")
}
fn sum_rule(rule: Rule) {
    let mut t = 0
    match rule {
        Rule::Within { most: m } => { t += m }
        Rule::Any => {}
    }
    println("${t}")
}

fn main() {
    sum_rule(Rule::Within { most: 5000000000 })
    sum_alias(Row { v: 1, a: 5000000000 })
    sum_box(Box::new(Row { v: 5000000000, a: 1 }))
    sum_generic(Boxed { v: 5000000000 })
    sum_rows(vec![Row { v: 5000000000, a: 1 }, Row { v: 5000000000, a: 1 }])
    sum_slot(Slot::Full(5000000000))
    let mut c = 0
    c += BIG
    println("${c}")
}
"#,
        )],
        "5000000000\n5000000000\n5000000000\n5000000000\n10000000000\n5000000000\n5000000000\n",
    );
}

#[test]
fn a_counter_takes_the_width_of_a_closures_result_and_of_an_if_value() {
    both(
        &[(
            "main.wj",
            r#"struct Row { v: int }

fn pick(r: Row, wide: bool) {
    let w = if wide { r.v } else { 1 }
    let mut t = 0
    t += w
    println("${t}")
}

fn main() {
    let r = Row { v: 5000000000 }
    let get = |k: int| k + 5000000000
    let mut t = 0
    t += get(1)
    println("${t}")
    let pair = (r.v, 2)
    let mut p = 0
    p += pair.0
    println("${p}")
    pick(r, true)
    let mut makers: Vec<fn() -> int> = Vec::new()
    makers.push(|| 5000000000)
    let mut late = 0
    for make in makers {
        late += make()
    }
    println("${late}")
}
"#,
        )],
        "5000000001\n5000000000\n5000000000\n5000000000\n",
    );
}

#[test]
fn a_counter_takes_the_width_of_another_modules_constant() {
    both(
        &[
            ("limits.wj", "pub const LIMIT: int = 5000000000\n"),
            (
                "main.wj",
                r#"mod limits

struct Row { v: int }

fn past(r: Row) {
    println("${limits::LIMIT + 1}")
    let mut t = 1
    t += limits::LIMIT
    println("${t}")
    println("${5 - r.v}")
}

fn main() {
    past(Row { v: 5000000000 })
}
"#,
            ),
        ],
        "5000000001\n5000000001\n-4999999995\n",
    );
}

/// An `int` and an `i32`, both declared, meet at the wider one.
#[test]
fn an_i32_beside_an_int_is_widened_and_the_int_is_not_cut() {
    both(
        &[(
            "main.wj",
            r#"struct Row { v: int, w: i32 }

fn add(r: Row, w: i32) {
    let v = r.v
    let mut n: i32 = w
    n = n + 1
    println("${v + n} ${v < n}")
}

fn main() {
    add(Row { v: 5000000000, w: 7 }, 6)
}
"#,
        )],
        "5000000007 false\n",
    );
}

/// The first element of a list has the width of what the list holds.
#[test]
fn a_list_that_starts_with_a_literal_takes_the_width_of_the_next_element() {
    both(
        &[(
            "main.wj",
            r#"struct Row { v: i32 }

fn main() {
    let row = Row { v: 7 }
    let mut kept = Vec::new()
    kept.push(0)
    kept.push(row.v)
    println("${kept[0] + kept[1]}")
}
"#,
        )],
        "7\n",
    );
}

/// `conn.read(n)` returns std's `NetResult<Vec<u8>>`: the alias is std's, and the length it gives is not cut.
#[test]
fn a_length_behind_a_std_alias_is_not_cut() {
    let tmp = TempDir::new().unwrap();
    let (dir, out) = (tmp.path().join("p"), tmp.path().join("out"));
    fs::create_dir_all(&dir).unwrap();
    let source = r#"use std::net::TcpStream

fn drain(conn: TcpStream) -> Result<(), string> {
    let mut conn = conn
    let mut total = 0
    loop {
        let chunk = conn.read(2)?
        if chunk.len() == 0 {
            break
        }
        total = total + chunk.len()
    }
    println("${total}")
    Ok(())
}

fn main() {}
"#;
    fs::write(dir.join("main.wj"), source).unwrap();
    build(&dir, &out);
    let main_rs = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    assert!(!main_rs.contains(" as i32"), "a length must not be cut to a guess:\n{main_rs}");
}

/// A value of a type the compiler cannot find is not cut to fit a guess: the build names the counter and asks for its type,
/// and with the type written it builds.
#[test]
fn a_number_whose_type_cannot_be_found_is_refused_not_cut() {
    let program = |counter: &str| {
        format!(
            "fn main() {{\n    let most = [3, 5000000000].iter().copied().reduce(|a, b| if a > b {{ a }} else {{ b }})\n    let mut {counter} = 0\n    total += most.unwrap()\n    println(\"${{total}}\")\n}}\n"
        )
    };
    let tmp = TempDir::new().unwrap();
    let wj = |counter: &str| {
        let dir = tmp.path().join("p");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.wj"), program(counter)).unwrap();
        Command::new(WJ).arg("build").arg(&dir).arg("-o").arg(tmp.path().join("out")).args(["--no-cargo", "--no-lint"]).output().expect("wj build")
    };
    let refused = wj("total");
    let said = String::from_utf8_lossy(&refused.stderr).to_string();
    assert!(!refused.status.success(), "the build must stop:\n{said}");
    assert!(said.contains("the type of `total` is not known here") && said.contains("main.wj:4:"), "{said}");
    assert!(said.contains("let total: int = .."), "{said}");
    let typed = wj("total: int");
    assert!(typed.status.success(), "{}", String::from_utf8_lossy(&typed.stderr));
}
