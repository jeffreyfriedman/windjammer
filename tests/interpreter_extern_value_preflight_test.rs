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

//! The default `wj run` chooses the compiled path before the program has any effect when it uses an `extern fn` nothing
//! serves (`RunOutcome::NeedsCompiled`). An extern used only as a function value (`let g = host_only; apply(g, ..)`) is a
//! use like a call: the load preflight records it through the same resolver (`fn_refs` beside `calls`), so it needs no
//! special case where the value is finally called.
//!
//! Must-fail: remove the `fn_refs` loop in `interpreter::preflight::check` and
//! `an_extern_used_only_as_a_function_value_needs_the_compiled_path` goes red (the run is interpreted and traps).

use std::fs;
use tempfile::TempDir;
use windjammer::interpreter::runner::{run_entry, EntryOptions, RunOutcome};

const DECL: &str = "extern fn host_only(x: string) -> bool\n";
const APPLY: &str = "fn apply(f: fn(string) -> bool, x: string) -> bool {\n    f(x)\n}\n";

fn outcome(src: &str) -> RunOutcome {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("main.wj");
    fs::write(&file, src).unwrap();
    run_entry(&file, Vec::new(), EntryOptions { fallback: true, ..Default::default() })
}

fn needs_compiled(src: &str) -> Option<String> {
    match outcome(src) {
        RunOutcome::NeedsCompiled(e) => Some(e.message),
        RunOutcome::Exited(_) => None,
    }
}

#[test]
fn an_extern_used_only_as_a_function_value_needs_the_compiled_path() {
    let src = format!("{DECL}{APPLY}fn main() {{\n    println(\"start\")\n    let g = host_only\n    println(\"${{apply(g, \"a\")}}\")\n}}\n");
    let m = needs_compiled(&src).expect("a function-value use chooses the compiled path");
    assert!(m.contains("host_only") && m.contains("ffi.extern_fn"), "{m}");
}

#[test]
fn an_extern_passed_straight_as_an_argument_needs_the_compiled_path() {
    let src = format!("{DECL}{APPLY}fn main() {{\n    println(\"${{apply(host_only, \"a\")}}\")\n}}\n");
    assert!(needs_compiled(&src).is_some());
}

/// Control: the direct call chose the compiled path before, and still does.
#[test]
fn a_direct_call_still_needs_the_compiled_path() {
    let src = format!("{DECL}fn main() {{\n    println(\"${{host_only(\"a\")}}\")\n}}\n");
    assert!(needs_compiled(&src).is_some_and(|m| m.contains("host_only")));
}

/// Control: a declared extern the program never uses, and a local that only shares its name, do not leave the interpreter.
#[test]
fn an_unused_extern_and_a_local_of_the_same_name_stay_interpreted() {
    let unused = format!("{DECL}fn main() {{\n    println(\"fine\")\n}}\n");
    assert!(needs_compiled(&unused).is_none(), "a declaration alone is not a use");
    let shadow = format!("{DECL}fn main() {{\n    let host_only = 3\n    println(\"${{host_only}}\")\n}}\n");
    assert!(needs_compiled(&shadow).is_none(), "a local named like the extern is not the extern");
}
