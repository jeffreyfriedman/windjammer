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
    feature = "integration_tests",
))]

//! A Copy enum with payloads, used from another module of its library.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn package(root: &Path, name: &str, lib: bool, deps: &[&str]) {
    let lib = if lib { "\n[lib]\n" } else { "" };
    let deps: String = deps.iter().map(|d| format!("{d} = {{ path = \"../{d}\" }}\n")).collect();
    write(root, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n{lib}\n[dependencies]\n{deps}"));
}

fn wj(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(WJ).args(args).current_dir(cwd).output().unwrap()
}

fn wj_ok(args: &[&str], cwd: &Path) {
    let out = wj(args, cwd);
    assert!(out.status.success(), "wj {args:?} failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// An enum that derives `Copy` because every payload is Copy (`B(int)`) is compared by value in every module of its
/// crate: a borrowed `d: &Kind` in a module that imports `Kind` is dereferenced (`xs[i] == *d`), as it is in the
/// module that declares it. rustc is the oracle.
#[test]
fn borrowed_copy_enum_from_another_module_is_compared_by_value() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "c8lib", true, &[]);
    write(t, "c8lib/src/mod.wj", "pub mod kind\npub mod check\npub use kind::Kind\npub use kind::Req\npub use check::allowed\n");
    write(t, "c8lib/src/kind.wj", "pub enum Kind {\n    A,\n    B(int),\n}\n\npub struct Req {\n    pub kind: Kind,\n    pub name: string,\n}\n");
    write(
        t,
        "c8lib/src/check.wj",
        "use crate::kind::Kind\nuse crate::kind::Req\n\nfn has(xs: Vec<Kind>, d: Kind) -> bool {\n    let mut i = 0\n    while i < xs.len() {\n        if xs[i] == d {\n            return true\n        }\n        i = i + 1\n    }\n    false\n}\n\npub fn allowed(xs: Vec<Kind>, req: Req) -> bool {\n    if req.name == \"\" {\n        return false\n    }\n    has(xs.clone(), req.kind)\n}\n",
    );
    for out in ["out_a", "out_b"] {
        wj_ok(&["build", "src", "--library", "--module-file", "--no-cargo", "-o", out], &t.join("c8lib"));
    }
    let lib = t.join("c8lib");
    assert_eq!(fs::read_to_string(lib.join("out_a/check.rs")).unwrap(), fs::read_to_string(lib.join("out_b/check.rs")).unwrap());
    let out = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "--crate-type", "lib", "--crate-name", "c8lib", "out_a/lib.rs", "-o", "libc8lib.rlib"]).current_dir(&lib).output().unwrap();
    assert!(out.status.success(), "rustc rejected the library:\n{}\n{}", String::from_utf8_lossy(&out.stderr), fs::read_to_string(lib.join("out_a/check.rs")).unwrap());
    write(&lib, "main.rs", "use c8lib::{allowed, Kind, Req};\nfn main() { println!(\"{} {}\", allowed(&vec![Kind::A, Kind::B(2)], Req { kind: Kind::B(2), name: \"x\".to_string() }), allowed(&vec![Kind::A], Req { kind: Kind::B(2), name: \"x\".to_string() })); }\n");
    let out = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "main.rs", "--extern", "c8lib=libc8lib.rlib", "-o", "prog"]).current_dir(&lib).output().unwrap();
    assert!(out.status.success(), "rustc rejected the caller:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&Command::new(lib.join("prog")).output().unwrap().stdout), "true false\n");
}
