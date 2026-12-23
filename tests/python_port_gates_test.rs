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

//! Repository scripts that were ported from Python/shell to interpreted Windjammer (`scripts/wj/*.wj`) stay
//! pinned to their originals: `scripts/wj/port_gates.wj` runs every case under `tests/py_ports/` and requires the
//! port's stdout, stderr, exit code and output files to equal what the original produced (recorded in the case).
//!
//! The ports use packages from windjammer-ecosystem, checked out (or symlinked) at the repository root as
//! `windjammer-ecosystem/`. Without it the tests skip and say so.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ecosystem_present() -> bool {
    if root().join("windjammer-ecosystem/packages").is_dir() {
        return true;
    }
    eprintln!("SKIPPED: windjammer-ecosystem/ is not checked out at the repository root");
    false
}

fn gate(cases: &Path, extra: &[&str]) -> Output {
    Command::new(WJ)
        .args(["run", "scripts/wj/port_gates.wj", "--wj", WJ, "--cases"])
        .arg(cases)
        .args(extra)
        .current_dir(root())
        .output()
        .unwrap()
}

#[test]
fn every_port_matches_its_recorded_original() {
    if !ecosystem_present() {
        return;
    }
    let out = gate(&root().join("tests/py_ports"), &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "port gates failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("port gate cases passed"), "{stdout}");
}

/// A gate that cannot fail proves nothing: damage one recorded expectation and the gate must say FAIL.
#[test]
fn a_damaged_expectation_fails_the_gate() {
    if !ecosystem_present() {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let src = root().join("tests/py_ports");
    fs::copy(src.join("ORIGIN"), tmp.path().join("ORIGIN")).unwrap();
    let case = tmp.path().join("check_versions/consistent");
    fs::create_dir_all(&case).unwrap();
    for f in ["cmd", "cmd.record", "expected.stdout", "expected.stderr", "expected.code"] {
        fs::copy(src.join("check_versions/consistent").join(f), case.join(f)).unwrap();
    }
    copy_dir(&src.join("check_versions/consistent/tree"), &case.join("tree"));
    let ok = gate(tmp.path(), &[]);
    assert!(ok.status.success(), "undamaged copy must pass:\n{}", String::from_utf8_lossy(&ok.stdout));
    let want = fs::read_to_string(case.join("expected.stdout")).unwrap();
    fs::write(case.join("expected.stdout"), want.replace("Workspace version", "Workspace  version")).unwrap();
    let bad = gate(tmp.path(), &[]);
    assert!(!bad.status.success(), "a damaged expectation must fail the gate");
    assert!(String::from_utf8_lossy(&bad.stdout).contains("FAIL check_versions/consistent"));
}

/// Timing-derived values must never reach a comparison: a run that prints `1.5e-05` (Rust prints small floats in
/// scientific notation) must normalize to `#` exactly like `0.25`. The shared `normalize` pattern of the
/// timing-printing cases covers every form a program can print for a float: signs, exponents, `inf` and `NaN`.
#[test]
fn number_masking_covers_every_number_form() {
    if !ecosystem_present() {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    fs::copy(root().join("tests/py_ports/ORIGIN"), tmp.path().join("ORIGIN")).unwrap();
    let case = tmp.path().join("rust_parity_run/number-forms");
    fs::create_dir_all(&case).unwrap();
    // the json-report case of bench_effects_overhead (t-9568c1) must use the same full pattern
    assert_eq!(
        fs::read(root().join("tests/py_ports/bench_effects_overhead/json-report/normalize")).unwrap(),
        fs::read(root().join("tests/py_ports/rust_parity_run/two-kernels/normalize")).unwrap(),
    );
    let forms = ["0.25", "-0.25", "1.5e-05", "2.0E+10", "-3e5", "1e-7", "inf", "-inf", "NaN", "nan", "Infinity"];
    let lines: String = forms.iter().map(|f| format!("\"v\": {f},\\n")).collect();
    fs::write(case.join("cmd"), format!("printf '{lines}'\n")).unwrap();
    fs::write(case.join("cmd.record"), fs::read(case.join("cmd")).unwrap()).unwrap();
    fs::copy(root().join("tests/py_ports/rust_parity_run/two-kernels/normalize"), case.join("normalize")).unwrap();
    fs::write(case.join("expected.stdout"), "\"v\": #,\n".repeat(forms.len())).unwrap();
    fs::write(case.join("expected.stderr"), "").unwrap();
    fs::write(case.join("expected.code"), "0\n").unwrap();
    let out = gate(tmp.path(), &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "a number form escaped the mask:\n{stdout}");
}

/// The mask lives in each case's `normalize` file, applied to what the port printed. A `sed` digit mask inside a
/// `cmd` runs first and hides forms it does not know (`#e-05`), so no case may carry one.
#[test]
fn no_case_masks_numbers_inside_its_cmd() {
    let offenders = cmds_masking_numbers(&root().join("tests/py_ports"));
    assert!(offenders.is_empty(), "digit-masking sed inside cmd (use a `normalize` file): {offenders:?}");
}

/// Every `cmd` / `cmd.record` under `dir` with a `sed` that uses a digit class (`[0-9]`, `[-+]?[0-9]`, `\d`, ...),
/// whatever its spelling: such a mask runs before `normalize` and hides number forms it does not know (`#e-14`).
fn cmds_masking_numbers(dir: &Path) -> Vec<String> {
    let mut offenders = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if matches!(p.file_name().and_then(|n| n.to_str()), Some("cmd" | "cmd.record")) {
                let text = fs::read_to_string(&p).unwrap();
                if text.contains("sed") && (text.contains("[0-9]") || text.contains("\\d")) {
                    offenders.push(p.strip_prefix(dir).unwrap().display().to_string());
                }
            }
        }
    }
    offenders
}

/// Must-fail for the scan above: the json-report `cmd` as it stood when `overhead_pct` flaked (t-9568c1) used a
/// `[-+]?`-prefixed mask that the old literal `s/[0-9]` search missed. The scan must flag it.
#[test]
fn the_cmd_mask_scan_flags_a_signed_digit_sed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let case = tmp.path().join("bench_effects_overhead/json-report");
    fs::create_dir_all(&case).unwrap();
    let old = "$WJ run $ALLOW $SCRIPTS/bench_effects_overhead.wj --wj $W/bin/fakewj --runs 2 --max-load 100000 --json out.json; sed -E \"s/[-+]?[0-9]+\\.[0-9]+/#/g\" out.json; rm -f out.json\n";
    fs::write(case.join("cmd"), old).unwrap();
    fs::write(case.join("cmd.record"), old).unwrap();
    assert_eq!(cmds_masking_numbers(tmp.path()).len(), 2, "a signed digit-class sed must be flagged");
    fs::write(case.join("cmd"), "cat out.json\n").unwrap();
    fs::write(case.join("cmd.record"), "cat out.json\n").unwrap();
    assert!(cmds_masking_numbers(tmp.path()).is_empty(), "a plain cat is not a mask");
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}
