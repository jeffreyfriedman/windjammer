//! A constant declared `int` is 64-bit wherever it is used. In a function with no return type the compiled
//! build computed `BIG + 1` at 32 bits when the operand was a constant, and printed a wrong number; beside a
//! 64-bit value it didn't build. Beside a literal that is 32-bit already, the constant still becomes one.

#[path = "common/scratch.rs"]
mod scratch;

fn verified(tag: &str, main: &str) -> Vec<String> {
    let dir = scratch::Scratch::new(tag);
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.lines().map(str::to_string).collect()
}

#[test]
fn a_large_int_constant_is_not_cut_to_32_bits() {
    let main = r#"const BIG: int = 3000000000
const TWICE: int = BIG * 2

struct Part { size: int }

fn takes(n: int) { println("${n}") }

fn main() {
    println("${BIG + 1} ${BIG * 2} ${BIG - 1} ${1 + BIG} ${BIG / 2} ${BIG % 7}")
    println("${TWICE + 1} ${-BIG - 1} ${(BIG + 1) * 2}")
    let part = Part { size: BIG }
    println("${part.size + 1} ${BIG + part.size}")
    takes(BIG + 1)
    assert_eq(BIG + 1, 3000000001)
    if BIG + 1 > 3000000000 { println("more") }
    let mut total = 0
    total = BIG + 1
    total += BIG
    println("${total}")
}
"#;
    let out = verified("int-const-wide", main);
    let want = [
        "3000000001 6000000000 2999999999 3000000001 1500000000 4",
        "6000000001 -3000000001 6000000002",
        "3000000001 6000000000",
        "3000000001",
        "more",
        "6000000001",
    ];
    assert_eq!(out, want);
}

/// Green before the fix too: a small constant handed on to a 32-bit argument.
#[test]
fn a_constant_still_goes_to_a_32_bit_argument() {
    let main = r#"const SIDE: int = 64

fn area(x: i32, y: i32) -> i32 { x * y }

fn main() {
    let half = SIDE / 2
    println("${area(half, 3)}")
    let step: i32 = 2
    println("${SIDE / step} ${area(SIDE, step)}")
    for y in 0..step { println("${SIDE + y}") }
}
"#;
    assert_eq!(verified("int-const-narrow", main), ["96", "32 128", "64", "65"]);
}
