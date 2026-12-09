//! The std conformance cases say what they print (`// EXPECTED OUTPUT:` in the header). This gate runs each
//! one on both engines, the interpreter and a compiled build, and compares stdout line for line, so a std
//! behavior that drifts (a flipped `is_retryable`, a dropped port, a changed fallback type) is red here.
//!
//! The process case starts children, so capabilities are off for these runs (`WJ_CAPS=off`).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const CASES: [&str; 4] = [
    "std_http_error_kinds",
    "std_mime_fallback",
    "std_process_cwd_and_status",
    "std_url_parse_format",
];

fn expected(src: &str) -> Vec<String> {
    src.lines()
        .skip_while(|l| l.trim() != "// EXPECTED OUTPUT:")
        .skip(1)
        .take_while(|l| l.starts_with("//"))
        .map(|l| l.trim_start_matches("//").trim_start().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn run_file(engine: &str, file: &Path) -> (Vec<String>, String) {
    let work = Scratch::new("std-conformance");
    let o = Command::new(WJ)
        .arg("run")
        .arg(engine)
        .arg(file)
        .current_dir(work.path())
        .env("WJ_CAPS", "off")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect();
    (out, String::from_utf8_lossy(&o.stderr).to_string())
}

fn check_case(engine: &str, name: &str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance/stdlib").join(format!("{name}.wj"));
    let want = expected(&std::fs::read_to_string(&file).unwrap());
    // The process case runs `pwd` and `sh`: without /bin/sh (Windows) it prints one SKIPPED line and stops.
    let want = if name == "std_process_cwd_and_status" && cfg!(windows) {
        vec!["[process_all] SKIPPED no /bin/sh (not unix)".to_string()]
    } else {
        want
    };
    assert!(!want.is_empty(), "{name}: no EXPECTED OUTPUT block");
    let (got, err) = run_file(engine, &file);
    assert_eq!(got, want, "{name} on {engine}\nstderr: {err}");
}

#[test]
fn std_conformance_cases_print_their_expected_output_interpreted() {
    for name in CASES {
        check_case("--interpret", name);
    }
}

#[test]
fn std_conformance_cases_print_their_expected_output_compiled() {
    for name in CASES {
        check_case("--compiled", name);
    }
}

/// A program's own `enum HttpError` is its own type: the builtin's text and methods must not reach it.
/// Methods are checked on both engines; the program's own `Display` (the interpreter once printed the
/// builtin's text for any enum named `HttpError`) on the interpreter.
#[test]
fn a_program_enum_named_http_error_keeps_its_own_methods_and_text() {
    let methods = r#"
enum HttpError {
    Timeout,
    Status(int),
}

impl HttpError {
    fn is_retryable(self) -> bool {
        false
    }

    fn label(self) -> string {
        match self {
            HttpError::Timeout => "mine: timeout",
            HttpError::Status(c) => "mine: status ${c}",
        }
    }
}

fn main() {
    let a = HttpError::Timeout
    let b = HttpError::Status(503)
    println("${a.label()} ${a.is_retryable()}")
    println("${b.label()} ${b.is_retryable()}")
}
"#;
    let work = Scratch::new("std-http-user-enum");
    let file = work.join("methods.wj");
    std::fs::write(&file, methods).unwrap();
    for engine in ["--interpret", "--compiled"] {
        let (got, err) = run_file(engine, &file);
        assert_eq!(got, vec!["mine: timeout false", "mine: status 503 false"], "{engine}\nstderr: {err}");
    }

    let display = r#"
enum HttpError {
    Timeout,
}

impl Display for HttpError {
    fn fmt(self, f: Formatter) -> FmtResult {
        write!(f, "mine: timeout")
    }
}

fn main() {
    let a = HttpError::Timeout
    println("${a}")
}
"#;
    let file = work.join("display.wj");
    std::fs::write(&file, display).unwrap();
    let (got, err) = run_file("--interpret", &file);
    assert_eq!(got, vec!["mine: timeout"], "stderr: {err}");
}
