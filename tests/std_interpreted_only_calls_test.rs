//! A std function that the interpreter runs and the compiled runtime lacks: `wj check` said nothing, `wj run` ran it,
//! and `wj build --no-cargo` wrote Rust that cargo rejects with E0425. A compiled build stops at the
//! call, and `wj check` reports it as the same error.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Output, Stdio};
use windjammer::stdlib_surface::std_functions::{instead, interpreted_only, INTERPRETED_ONLY, STD_FUNCTIONS};

/// A listed function that takes one int. Pick another from `INTERPRETED_ONLY` when the runtime gains this one.
const PROGRAM: &str = "use std::time\n\nfn main() {\n    let shift = time.duration_hours(8)\n    println(\"${shift:?}\")\n}\n";
const MESSAGE: &str = "the compiled runtime has no `std::time::duration_hours`";

fn wj(name: &str, program: &str, args: &[&str]) -> (bool, String) {
    let dir = Scratch::new(name);
    std::fs::write(dir.join("prog.wj"), program).unwrap();
    let Output { status, stdout, stderr } =
        Command::new(env!("CARGO_BIN_EXE_wj")).args(args).current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
    (status.success(), format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)))
}

#[test]
fn check_and_run_report_the_call_as_an_error() {
    assert!(interpreted_only("time", "duration_hours"));
    let (ok, text) = wj("interp-only-check", PROGRAM, &["check", "prog.wj"]);
    assert!(!ok && text.contains("error[WJ0002]") && text.contains(MESSAGE) && text.contains("prog.wj:4:"), "{text}");
    assert!(text.contains("wj check: 1 error(s), 0 warning(s)"), "reported once: {text}");
    assert!(text.contains("use `std::time::Duration::from_secs`"), "{text}");
    let (ok, text) = wj("interp-only-run", PROGRAM, &["run", "prog.wj"]);
    assert!(!ok && text.contains(MESSAGE), "{text}");
}

/// What an editor or an agent reads, not only the text of a terminal.
#[test]
fn the_machine_readable_report_has_the_error_too() {
    let (ok, text) = wj("interp-only-json", PROGRAM, &["check", "prog.wj", "--json"]);
    assert!(!ok && text.contains("\"WJ0002\"") && text.contains(MESSAGE), "{text}");
}

#[test]
fn a_compiled_build_stops_at_the_call() {
    for target in ["rust", "wasm"] {
        let (ok, text) = wj("interp-only-build", PROGRAM, &["build", "prog.wj", "--no-cargo", "--target", target, "-o", "out"]);
        assert!(!ok && text.contains("error[WJ0002]") && text.contains(MESSAGE) && text.contains("prog.wj:4:"), "{target}: {text}");
    }
}

#[test]
fn a_build_that_does_not_compile_through_rust_has_its_own_runtime() {
    let (ok, text) = wj("interp-only-js", PROGRAM, &["build", "prog.wj", "--target", "js", "-o", "out"]);
    assert!(!text.contains(MESSAGE), "{ok}: {text}");
}

#[test]
fn an_import_of_the_function_is_named_too() {
    let program = "use std::time::duration_hours\n\nfn main() {\n    let shift = duration_hours(8)\n    println(\"${shift:?}\")\n}\n";
    let (ok, text) = wj("interp-only-import", program, &["build", "prog.wj", "--no-cargo", "-o", "out"]);
    assert!(!ok && text.contains(MESSAGE) && text.contains("prog.wj:1:"), "{text}");
}

/// A braced import names the module as well as a plain one does; check and build used to say nothing about it.
#[test]
fn a_module_from_a_braced_import_is_judged_by_check_and_build() {
    let program = PROGRAM.replace("use std::time", "use std::{math, time}");
    for args in [&["check", "prog.wj"][..], &["build", "prog.wj", "--no-cargo", "-o", "out"]] {
        let (ok, text) = wj("interp-only-braces", &program, args);
        assert!(!ok && text.contains(MESSAGE) && text.contains("prog.wj:4:"), "{args:?}: {text}");
    }
}

/// The call is judged by what its path resolves to: a re-export under another name, and the full path.
#[test]
fn a_call_through_a_re_export_or_a_full_path_is_judged_by_check_and_build() {
    let program = "mod a {\n    pub use std::time as t\n}\nuse a::t\n\nfn main() {\n    let shift = t::duration_hours(8)\n    println(\"${shift:?} ${std::time::duration_hours(1):?}\")\n}\n";
    for args in [&["check", "prog.wj"][..], &["build", "prog.wj", "--no-cargo", "-o", "out"]] {
        let (ok, text) = wj("interp-only-paths", program, args);
        assert!(!ok && text.matches(MESSAGE).count() == 2 && text.contains("prog.wj:7:") && text.contains("prog.wj:8:"), "{args:?}: {text}");
    }
}

#[test]
fn a_local_value_named_like_the_module_is_not_judged() {
    let program = "struct M { k: float }\n\nimpl M {\n    fn duration_hours(self, a: float, b: float) -> float {\n        a + b + self.k\n    }\n}\n\nfn main() {\n    let time = M { k: 0.5 }\n    println(\"${time.duration_hours(3.0, 4.0)}\")\n}\n";
    let (ok, text) = wj("interp-only-local", program, &["build", "prog.wj", "--no-cargo", "-o", "out"]);
    assert!(ok && !text.contains("WJ0002"), "{text}");
}

#[test]
fn check_adds_nothing_to_a_program_that_builds() {
    let (ok, text) = wj("interp-only-clean", "use std::math\n\nfn main() {\n    println(\"${math.sqrt(9.0)}\")\n}\n", &["check", "prog.wj"]);
    assert!(ok && text.contains("0 error(s), 0 warning(s)"), "{text}");
}

/// Every listed name is a function `wj check` knows, so no line of the table is dead.
#[test]
fn every_listed_function_is_a_std_function() {
    for (module, names) in INTERPRETED_ONLY {
        let known = STD_FUNCTIONS.iter().find(|(m, _)| m == module).map(|(_, fs)| *fs).unwrap_or_default();
        for n in *names {
            assert!(known.contains(n), "{module}::{n}");
        }
    }
}

/// The help of the error sends a program to a function that a build has, for every listed one.
#[test]
fn every_listed_function_has_a_replacement_that_compiles() {
    for (module, names) in INTERPRETED_ONLY {
        for name in *names {
            let other = instead(module, name).unwrap_or_else(|| panic!("{module}::{name} has no replacement"));
            let (m, f) = other.split_once("::").unwrap();
            assert!(!interpreted_only(m, f), "{module}::{name}: {other}");
            let known = STD_FUNCTIONS.iter().any(|(k, fs)| *k == m && fs.contains(&f));
            assert!(known || other == "time::Duration::from_secs", "{module}::{name}: {other}");
        }
    }
}

/// `std/cli.wj` declares nothing but `cli::app`, so the check leaves it to the build until  replaces it. Delete
/// this test and `STOPS_ONLY_BUILDS` (src/check/std_calls.rs) when `app` leaves the table.
#[test]
fn cli_app_stops_a_build_and_not_the_check() {
    assert!(interpreted_only("cli", "app"));
    let program = "use std::cli\n\nfn main() {\n    let m = cli::app(\"tool\", \"1.0\", \"A tool\").parse()\n    println(\"${m.is_present(\"x\")}\")\n}\n";
    let (ok, text) = wj("interp-only-cli-check", program, &["check", "prog.wj"]);
    assert!(ok, "{text}");
    let (ok, text) = wj("interp-only-cli-build", program, &["build", "prog.wj", "--no-cargo", "-o", "out"]);
    assert!(!ok && text.contains("no `std::cli::app`") && text.contains("use `std::cli::new`"), "{text}");
}
