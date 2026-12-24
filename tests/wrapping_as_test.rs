//! `x.wrapping_as::<T>()` (SPEC-NUM-028): an integer keeps the low bits that fit `T`, on purpose. Both engines give the
//! same number, for every way a program can hold the integer, and both refuse a value that is not an integer.

use std::process::{Command, Output, Stdio};

fn wj(args: &[&str], program: &str) -> Output {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("main.wj"), program).unwrap();
    Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .arg("main.wj")
        .current_dir(d.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn same_both_ways(program: &str, want: &str) {
    let o = wj(&["run", "--verify", "--no-lint"], program);
    let err = text(&o.stderr);
    assert_eq!(text(&o.stdout), want, "interpreted output: {err}");
    assert!(o.status.success() && err.contains("wj verify: OK"), "{err}");
}

#[test]
fn the_integer_may_come_from_anywhere() {
    same_both_ways(
        r#"struct Row { id: int, parts: Vec<u64> }

fn low(n: int) -> u8 { n.wrapping_as::<u8>() }

fn sum(rows: Vec<Row>) -> u32 {
    let mut h: u32 = 0
    for r in rows {
        h = h.wrapping_mul(31).wrapping_add(r.id.wrapping_as::<u32>())
        for p in r.parts {
            h ^= (p >> 32).wrapping_as::<u32>() ^ p.wrapping_as::<u32>()
        }
    }
    h
}

fn main() {
    let xs = [300, -1, 65536 + 7]
    let bytes = xs.iter().map(|x| x.wrapping_as::<u8>()).collect::<Vec<u8>>()
    println("${bytes:?} ${low(511)} ${xs[0].wrapping_as::<i8>()} ${xs.len().wrapping_as::<u8>()}")
    for (i, x) in xs.iter().enumerate() {
        println("${i.wrapping_as::<i32>()} ${x.wrapping_as::<u16>()}")
    }
    let some = (xs[2] - xs[1]).wrapping_as::<u8>()
    println("${some} ${sum([Row { id: -5, parts: [18446744073709551615, 4294967296] }])}")
    println("${"513".parse::<int>().unwrap_or(0).wrapping_as::<u8>()} ${if some > 3 { 257 } else { 258 }.wrapping_as::<u8>()}")
}
"#,
        &format!(
            "[44, 255, 7] 255 44 3\n0 300\n1 65535\n2 7\n8 {}\n1 1\n",
            (-5i64 as u32) ^ 1
        ),
    );
}

#[test]
fn check_names_what_is_not_an_integer() {
    for (value, found) in [
        ("2.5", "float"),
        ("true", "bool"),
        ("'a'", "char"),
        ("\"a\"", "string"),
    ] {
        let o = wj(&["check"], &format!("fn main() {{\n    let x = {value}\n    println(\"${{x.wrapping_as::<u8>()}}\")\n}}\n"));
        let out = text(&o.stdout) + &text(&o.stderr);
        assert!(
            !o.status.success()
                && out.contains(&format!(
                    "`wrapping_as` converts an integer, found `{found}`"
                )),
            "{value}: {out}"
        );
    }
}

/// The cut to 32 bits happens first and the result is what the index sees: the pair is not folded into one conversion.
#[test]
fn a_cut_value_stays_cut_when_it_is_converted_again() {
    same_both_ways(
        r#"fn main() {
    let xs = [10, 20, 30]
    let n = 4294967298
    println("${xs[n.wrapping_as::<i32>() as usize]} ${n.wrapping_as::<i32>() as usize} ${n.wrapping_as::<u32>() as int}")
}
"#,
        "30 2 2\n",
    );
}

#[test]
fn a_value_that_is_not_an_integer_is_refused_by_both_engines() {
    for value in [
        "2.5",
        "true",
        "'a'",
        "\"a\"",
        "[2.5].iter().map(|x| x * 2.0).sum::<float>()",
    ] {
        let program = format!(
            "fn main() {{\n    let x = {value}\n    println(\"${{x.wrapping_as::<u8>()}}\")\n}}\n"
        );
        for engine in ["--interpret", "--compiled"] {
            let o = wj(&["run", engine, "--no-lint"], &program);
            assert!(
                !o.status.success() && o.stdout.is_empty(),
                "{value} {engine}: {}{}",
                text(&o.stdout),
                text(&o.stderr)
            );
        }
    }
}

#[test]
fn the_target_is_an_integer_type_that_is_written_out() {
    for call in [
        "wrapping_as()",
        "wrapping_as::<float>()",
        "wrapping_as::<u8>(1)",
        "wrapping_as::<u8, u8>()",
        "wrapping_as::<string>()",
    ] {
        let o = wj(
            &["check"],
            &format!("fn main() {{\n    let n = 300\n    println(\"${{n.{call}}}\")\n}}\n"),
        );
        let out = text(&o.stdout) + &text(&o.stderr);
        assert!(
            !o.status.success() && out.contains("x.wrapping_as::<u8>()"),
            "{call}: {out}"
        );
    }
}

/// Go and JavaScript keep the same bits, for a number with no written type too.
#[test]
fn the_portable_backends_keep_the_same_bits() {
    let program = "fn low(n: int) -> u8 { n.wrapping_as::<u8>() }\nfn main() {\n    let n = 300\n    println(\"${low(511)} ${n.wrapping_as::<i8>()} ${(n * -1000).wrapping_as::<u16>()} ${(-1).wrapping_as::<u64>()} ${\"abc\".len().wrapping_as::<u8>()}\")\n}\n";
    for (target, runner, version) in [("go", "go", "version"), ("js", "node", "--version")] {
        if Command::new(runner).arg(version).output().is_err() {
            continue;
        }
        let o = wj(&["run", "--no-lint", "--target", target], program);
        assert!(o.status.success() && text(&o.stdout).contains("255 44 27680 18446744073709551615 3\n"), "{target}: {}{}", text(&o.stdout), text(&o.stderr));
    }
}
