#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! `Type::m(x, ..)` on a built-in type names a function of that type, in the interpreter as in a compiled build: `m` is
//! never looked up on the type of the first argument. The compiled program is the oracle for every case here. The
//! interpreter used to turn `String::len(xs)` into `xs.len()`, to report a name `String` does not have as a missing
//! method of `Vec`, and to lose what `String::push_str(&mut s, "x")` writes.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::Command;

fn wj(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .current_dir(dir)
        .env(
            "CARGO_TARGET_DIR",
            scratch::shared_cache_dir("std-utf8-target"),
        )
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

const ENGINES: [&str; 2] = ["--interpret", "--compiled"];

/// What the type has: a method through its type's path, imported or not, through a shared pointer, and one that writes
/// its receiver.
#[test]
fn a_type_path_calls_the_method_of_the_named_type_in_both_engines() {
    let dir = Scratch::new("type-path-ok");
    let src = r#"use std::collections::HashMap
use std::rc::Rc

fn main() {
    let xs: Vec<int> = [3, 1, 2]
    let mut m: HashMap<string, int> = HashMap::new()
    m.insert("a", 1)
    let shared = Rc::new("abcd")
    println("${Vec::len(xs)} ${HashMap::len(m)} ${String::len(shared)} ${str::to_uppercase("up")}")
    println("${i64::max(3, 4)} ${Option::is_some(Some(1))} ${char::is_alphabetic('x')}")
    println(Rc::to_string(&shared))
    let mut s = "a"
    String::push_str(&mut s, "bc")
    println(s)
}
"#;
    std::fs::write(dir.join("ok.wj"), src).unwrap();
    for engine in ENGINES {
        let (ok, out, err) = wj(dir.path(), &["run", engine, "--no-lint", "ok.wj"]);
        assert!(ok, "{engine}: {out}{err}");
        assert_eq!(out, "3 1 4 UP\n4 true true\nabcd\nabc\n", "{engine}: {err}");
    }
}

/// What the type does not have, or a value of another type: refused by both engines with the same code, and the
/// interpreter's message names the type the path names.
#[test]
fn a_type_path_never_uses_the_type_of_its_argument() {
    for (name, call, code, says) in [
        (
            "string-len",
            "String::len(xs)",
            "WJ0003",
            "expected `String`, found `Vec`",
        ),
        (
            "vec-is-empty",
            "Vec::is_empty(s)",
            "WJ0003",
            "expected `Vec`, found `String`",
        ),
        (
            "map-len",
            "HashMap::len(xs)",
            "WJ0003",
            "expected `HashMap`, found `Vec`",
        ),
        (
            "int-max",
            "i64::max(s, 3)",
            "WJ0003",
            "expected `i64`, found `String`",
        ),
        (
            "result-is-ok",
            "Result::is_ok(Some(1))",
            "WJ0003",
            "expected `Result`, found `Option`",
        ),
        (
            "no-such-string-method",
            "String::frobnicate(xs)",
            "WJ0015",
            "`String` has no method `frobnicate`",
        ),
        (
            "no-such-vec-method",
            "Vec::from_utf8_lossy(xs)",
            "WJ0015",
            "`Vec` has no method `from_utf8_lossy`",
        ),
        (
            "no-such-map-method",
            "HashMap::from_utf8(xs)",
            "WJ0015",
            "`HashMap` has no method `from_utf8`",
        ),
        // a pointer's path does not reach the methods of the value it holds (a path does not deref)
        (
            "box-len",
            "Box::len(xs)",
            "WJ0015",
            "`Box` has no method `len`",
        ),
        (
            "rc-len",
            "Rc::len(xs)",
            "WJ0015",
            "`Rc` has no method `len`",
        ),
    ] {
        let dir = Scratch::new("type-path-bad");
        let src = format!(
            "use std::collections::HashMap\nuse std::rc::Rc\n\nfn main() {{\n    let m: HashMap<int, int> = HashMap::new()\n    let xs: Vec<int> = [3, 1, 2]\n    let s = \"abc\"\n    println(\"${{m.len()}} ${{xs.len()}} ${{s}}\")\n    println(\"called ${{{call}}}\")\n}}\n"
        );
        std::fs::write(dir.join("bad.wj"), &src).unwrap();
        for engine in ENGINES {
            let (ok, out, err) = wj(dir.path(), &["run", engine, "--no-lint", "bad.wj"]);
            assert!(
                !ok && !out.contains("called"),
                "{name} {engine} must be refused: {out}{err}"
            );
            assert!(err.contains(code), "{name} {engine} reports {code}: {err}");
            assert!(
                engine == "--compiled" || err.contains(says),
                "{name}: `{says}` in {err}"
            );
        }
    }
}

/// A method that writes its receiver, called through its type, writes the place its `&mut` names, whatever that place
/// is: a field, an element, or the caller's variable behind a `&mut` parameter. A receiver taken as a copy loses the
/// write (`a` instead of `ax`).
#[test]
fn a_writing_method_through_its_type_writes_a_field_an_element_and_a_mut_parameter() {
    for (name, body, want) in [
        (
            "field",
            "    let mut p = P { name: \"a\" }\n    String::push_str(&mut p.name, \"x\")\n    println(p.name)\n",
            "ax\n",
        ),
        (
            "index",
            "    let mut rows: Vec<Vec<int>> = [[1], [2]]\n    Vec::push(&mut rows[1], 9)\n    println(\"${rows[1].len()} ${rows[1][1]}\")\n",
            "2 9\n",
        ),
        (
            "mut-parameter",
            "    let mut t = \"a\"\n    add_x(&mut t)\n    println(t)\n",
            "ax\n",
        ),
    ] {
        let dir = Scratch::new("type-path-place");
        let src = format!(
            "struct P {{\n    name: string,\n}}\n\nfn add_x(s: &mut string) {{\n    String::push_str(s, \"x\")\n}}\n\nfn main() {{\n{body}}}\n"
        );
        std::fs::write(dir.join("w.wj"), &src).unwrap();
        for engine in ENGINES {
            let (ok, out, err) = wj(dir.path(), &["run", engine, "--no-lint", "w.wj"]);
            assert!(ok, "{name} {engine}: {out}{err}\n{src}");
            assert_eq!(out, want, "{name} {engine}: {err}\n{src}");
        }
    }
}

/// A method that writes its receiver takes `&mut T`: without it the write would be lost, and a compiled build refuses it.
#[test]
fn a_writing_method_through_its_type_needs_a_mutable_reference() {
    let dir = Scratch::new("type-path-write");
    std::fs::write(dir.join("w.wj"), "fn main() {\n    let mut s = \"a\"\n    String::push_str(s, \"bc\")\n    println(\"wrote ${s}\")\n}\n").unwrap();
    for engine in ENGINES {
        let (ok, out, err) = wj(dir.path(), &["run", engine, "--no-lint", "w.wj"]);
        assert!(
            !ok && !out.contains("wrote") && err.contains("WJ0003"),
            "{engine}: {out}{err}"
        );
    }
}

/// A removed decode in a package module, reached from `wj test --interpret` (which runs without the whole of `wj check`):
/// the failure is `WJ0002` naming the replacement, not a missing method of the argument's type.
#[test]
fn a_removed_decode_in_a_package_module_is_reported_on_string() {
    for (method, arg) in [
        ("from_utf8_lossy", "bytes"),
        ("from_utf8_lossy", "bytes.as_slice()"),
        ("from_utf8", "bytes"),
    ] {
        let dir = Scratch::new("type-path-removed");
        for d in ["src", "tests"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(
            dir.join("wj.toml"),
            "[package]\nname = \"textkit\"\nversion = \"0.1.0\"\n\n[lib]\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/mod.wj"), "pub mod tokens\n").unwrap();
        std::fs::write(
            dir.join("src/tokens.wj"),
            format!("pub fn decode(ids: Vec<int>) -> string {{\n    let mut bytes: Vec<u8> = Vec::new()\n    for id in ids {{\n        bytes.push(id as u8)\n    }}\n    String::{method}({arg}).to_string()\n}}\n"),
        )
        .unwrap();
        std::fs::write(dir.join("tests/tokens_test.wj"), "use textkit::tokens::decode\n\n@test\nfn decodes() {\n    assert_eq(decode([97]), \"a\")\n}\n").unwrap();
        let (ok, out, err) = wj(dir.path(), &["test", "--interpret"]);
        let all = format!("{out}{err}");
        assert!(
            !ok && all.contains("WJ0002")
                && all.contains(&format!("cannot find function `{method}` in `String`")),
            "{method}({arg}): {all}"
        );
        assert!(
            all.contains("encoding::utf8_decode") && !all.contains("has no method"),
            "{method}({arg}): {all}"
        );
    }
}
