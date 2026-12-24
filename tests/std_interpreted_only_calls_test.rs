//! A std function that `std/*.wj` does not declare is `WJ0002` in `wj check`, `wj run` and every `wj build` target, so a
//! program is never accepted by one command and refused by another. The functions the interpreter used to run and the
//! compiled runtime lacked (`time::duration_hours`, `csv::parse_bytes`, ..) are gone from both engines and from
//! `std/*.wj`; this gate calls each and expects the same refusal everywhere.
//!
//! The one function that still differs is `cli::app`: the interpreter has it, the compiled runtime does not
//! (`tests/std_runtime_gaps.txt`), and `wj check` accepts it because `std/cli.wj` declares it. The last test pins that
//! difference until the compiled runtime has an `app`.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Output, Stdio};

/// `(module, function, a call that passes the arguments the function took)`: every function removed from std.
const REMOVED: &[(&str, &str, &str)] = &[
    ("config", "get", "config.get(\"k\")"),
    ("config", "get_backend", "config.get_backend()"),
    ("config", "get_or", "config.get_or(\"k\", \"d\")"),
    ("config", "has_backend", "config.has_backend()"),
    ("crypto", "hash_password_with_cost", "crypto.hash_password_with_cost(\"p\", 4)"),
    ("csv", "parse_bytes", "csv.parse_bytes(\"a,b\".as_bytes())"),
    ("csv", "reader_with_delimiter", "csv.reader_with_delimiter(\"a;b\", 59)"),
    ("csv", "writer_with_delimiter", "csv.writer_with_delimiter(59)"),
    ("encoding", "json_decode", "encoding.json_decode(\"1\")"),
    ("encoding", "json_encode", "encoding.json_encode(1)"),
    ("encoding", "json_encode_pretty", "encoding.json_encode_pretty(1)"),
    ("random", "random", "random.random()"),
    ("time", "duration_days", "time.duration_days(1)"),
    ("time", "duration_hours", "time.duration_hours(8)"),
    ("time", "duration_minutes", "time.duration_minutes(5)"),
    ("time", "duration_seconds", "time.duration_seconds(30)"),
];

fn program(module: &str, call: &str) -> String {
    format!("use std::{module}\n\nfn main() {{\n    let x = {call}\n    println(\"${{x:?}}\")\n}}\n")
}

fn wj(name: &str, program: &str, args: &[&str]) -> (bool, String) {
    let dir = Scratch::new(name);
    std::fs::write(dir.join("prog.wj"), program).unwrap();
    let Output { status, stdout, stderr } =
        Command::new(env!("CARGO_BIN_EXE_wj")).args(args).current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
    (status.success(), format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)))
}

fn message(module: &str, func: &str) -> String {
    format!("cannot find function `{func}` in `std::{module}`")
}

#[test]
fn check_run_and_every_build_target_refuse_each_removed_function_the_same_way() {
    for (module, func, call) in REMOVED {
        let src = program(module, call);
        let want = message(module, func);
        let (ok, text) = wj("removed-check", &src, &["check", "prog.wj"]);
        assert!(!ok && text.contains("error[WJ0002]") && text.contains(&want) && text.contains("prog.wj:4:"), "check {module}::{func}: {text}");
        let (ok, text) = wj("removed-run", &src, &["run", "prog.wj"]);
        assert!(!ok && text.contains(&want), "run {module}::{func}: {text}");
        for target in ["rust", "wasm", "js"] {
            let (ok, text) = wj("removed-build", &src, &["build", "prog.wj", "--no-cargo", "--target", target, "-o", "out"]);
            assert!(!ok && text.contains("error[WJ0002]") && text.contains(&want), "build --target {target} {module}::{func}: {text}");
        }
    }
}

/// What an editor or an agent reads, not only the text of a terminal.
#[test]
fn the_machine_readable_report_has_the_error_too() {
    let (ok, text) = wj("removed-json", &program("time", "time.duration_hours(8)"), &["check", "prog.wj", "--json"]);
    assert!(!ok && text.contains("\"WJ0002\"") && text.contains(&message("time", "duration_hours")), "{text}");
}

/// A braced import names the module as well as a plain one does.
#[test]
fn a_module_from_a_braced_import_is_judged_by_check_and_build() {
    let src = program("{math, time}", "time.duration_hours(8)");
    for args in [&["check", "prog.wj"][..], &["build", "prog.wj", "--no-cargo", "-o", "out"]] {
        let (ok, text) = wj("removed-braces", &src, args);
        assert!(!ok && text.contains(&message("time", "duration_hours")) && text.contains("prog.wj:4:"), "{args:?}: {text}");
    }
}

/// The call is judged by what its path resolves to: a re-export under another name, and the full path.
#[test]
fn a_call_through_a_re_export_or_a_full_path_is_judged_by_check_and_build() {
    let src = "mod a {\n    pub use std::time as t\n}\nuse a::t\n\nfn main() {\n    let shift = t::duration_hours(8)\n    println(\"${shift:?} ${std::time::duration_hours(1):?}\")\n}\n";
    for args in [&["check", "prog.wj"][..], &["build", "prog.wj", "--no-cargo", "-o", "out"]] {
        let (ok, text) = wj("removed-paths", src, args);
        let want = message("time", "duration_hours");
        assert!(!ok && text.matches(&want).count() == 2 && text.contains("prog.wj:7:") && text.contains("prog.wj:8:"), "{args:?}: {text}");
    }
}

#[test]
fn a_local_value_named_like_the_module_is_not_judged() {
    let src = "struct M { k: float }\n\nimpl M {\n    fn duration_hours(self, a: float, b: float) -> float {\n        a + b + self.k\n    }\n}\n\nfn main() {\n    let time = M { k: 0.5 }\n    println(\"${time.duration_hours(3.0, 4.0)}\")\n}\n";
    let (ok, text) = wj("removed-local", src, &["build", "prog.wj", "--no-cargo", "-o", "out"]);
    assert!(ok && !text.contains("WJ0002"), "{text}");
}

#[test]
fn check_adds_nothing_to_a_program_that_builds() {
    let (ok, text) = wj("removed-clean", "use std::math\n\nfn main() {\n    println(\"${math.sqrt(9.0)}\")\n}\n", &["check", "prog.wj"]);
    assert!(ok && text.contains("0 error(s), 0 warning(s)"), "{text}");
}

/// `std/cli.wj` declares `app`, the interpreter runs it, and the compiled runtime has `cli::new` instead: `wj check`
/// accepts the call and a build that compiles through Rust does not. This is the one difference left between the
/// commands; it ends when the runtime has `app` (then drop `cli::app` from `tests/std_runtime_gaps.txt` and this test).
#[test]
fn cli_app_is_the_one_documented_difference() {
    let gaps = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/std_runtime_gaps.txt")).unwrap();
    assert!(gaps.lines().any(|l| l == "cli::app"), "cli::app is a listed gap");
    let src = "use std::cli\n\nfn main() {\n    let m = cli::app(\"tool\", \"1.0\", \"A tool\").parse()\n    println(\"${m.is_present(\"x\")}\")\n}\n";
    let (ok, text) = wj("cli-app-check", src, &["check", "prog.wj"]);
    assert!(ok && !text.contains("WJ0002"), "{text}");
}
