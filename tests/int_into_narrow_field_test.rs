//! An `int` given to a narrower struct field is a type error, as it is at a `let`, an argument and a list element
//! (docs/design/int-conversion-table.md). `Two { x: n }` with `n: int` and `x: u32` was emitted as `x: n as u32`,
//! so `5000000000` became `705032704` with no message.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj(dir: &std::path::Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .env("WJ_NO_STALE_WARN", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

/// A value known before the program runs is named; any other `int` needs a cast.
const KNOWN: &str = "5000000000 does not fit in `u32`";
const CONFLICT: &str = "expected `u32`, found `int` in field `x` of `Two`";

#[test]
fn an_int_variable_into_a_u32_field_is_refused_both_ways() {
    let dir = Scratch::new("narrow-field");
    let programs = [
        ("a variable", KNOWN, "fn main() {\n    let n: int = 5000000000\n    println(\"${Two { x: n }.x}\")\n}\n"),
        ("a call", CONFLICT, "fn big() -> int { 5000000000 }\n\nfn main() { println(\"${Two { x: big() }.x}\") }\n"),
        ("a parameter", CONFLICT, "fn two(n: int) -> Two { Two { x: n } }\n\nfn main() { println(\"${two(5000000000).x}\") }\n"),
    ];
    for (value, message, program) in programs {
        std::fs::write(
            dir.join("main.wj"),
            format!("struct Two {{ x: u32 }}\n\n{program}"),
        )
        .unwrap();
        for mode in ["--interpret", "--compiled"] {
            let (ok, out, err) = wj(&dir, &["run", mode, "--no-lint", "main.wj"]);
            assert!(!ok, "{value}, {mode}: ran and printed {out}");
            assert!(
                format!("{out}{err}").contains(message),
                "{value}, {mode}: {out}{err}"
            );
        }
    }
}

/// The struct may be declared in another file: the build knows its fields too.
#[test]
fn the_build_refuses_it_for_a_struct_of_another_file() {
    let dir = Scratch::new("narrow-field-files");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("wj.toml"),
        "[package]\nname = \"narrow\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/types.wj"), "pub struct Two { pub x: u32 }\n").unwrap();
    std::fs::write(dir.join("src/main.wj"), "use crate::types::Two\n\nfn main() {\n    let n: int = 5000000000\n    let t = Two { x: n }\n    println(\"${t.x}\")\n}\n").unwrap();
    let (ok, out, err) = wj(&dir, &["run", "--compiled", "--no-lint"]);
    assert!(!ok, "ran and printed {out}");
    assert!(format!("{out}{err}").contains(KNOWN), "{out}{err}");
}

/// What converts still converts: a number with no declared type takes the field's, a cast says it, and `i32` goes
/// into the wider `int`.
#[test]
fn numbers_that_convert_still_do() {
    let dir = Scratch::new("narrow-field-ok");
    std::fs::write(
        dir.join("main.wj"),
        "struct A { k: u32 }\n\nstruct B { j: i32, i: int, z: usize }\n\nfn several(v: Vec<int>) -> B {\n    let mut j = 0\n    for x in v { if x > 1 { j += 1 } }\n    B { j: j, i: j, z: j as usize }\n}\n\nfn main() {\n    let n = 5\n    let wide: int = 4294967297\n    let b = several([1, 2, 3])\n    println(\"${A { k: n }.k} ${A { k: wide.wrapping_as::<u32>() }.k} ${b.j} ${b.i} ${b.z}\")\n}\n",
    )
    .unwrap();
    let (ok, out, err) = wj(&dir, &["run", "--verify", "--no-lint", "main.wj"]);
    assert!(ok && err.contains("wj verify: OK"), "{out}{err}");
    assert_eq!(out, "5 1 2 2 2\n");
}
