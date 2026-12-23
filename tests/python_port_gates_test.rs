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

/// The one number mask of every timing-printing case. Each alternative takes an optional leading `+` or `-`, so a
/// value printed with a sign (`{:+.1f}`, `signed(..)`) masks to `#` whichever sign timing noise gives it.
const NUMBER_MASK: &str =
    r"[-+]?[0-9]+(?:\.[0-9]+)?[eE][-+]?[0-9]+|[-+]?[0-9]+\.[0-9]+|[-+]?\b(?:[Ii]nf(?:inity)?|NaN|nan)\b";

/// Every form a program can print for a float: signs, exponents, `inf` and `NaN`.
const NUMBER_FORMS: [&str; 14] = [
    "0.25", "-0.25", "+0.25", "1.5e-05", "+1.5e-05", "2.0E+10", "-3e5", "1e-7", "inf", "-inf", "+inf", "NaN", "nan",
    "Infinity",
];

/// Timing-derived values must never reach a comparison: a run that prints `1.5e-05` (Rust prints small floats in
/// scientific notation) must normalize to `#` exactly like `0.25`, and `+8.3` exactly like `-8.3`. This runs the
/// forms through the gate itself with the shared `normalize` file.
#[test]
fn number_masking_covers_every_number_form() {
    if !ecosystem_present() {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    fs::copy(root().join("tests/py_ports/ORIGIN"), tmp.path().join("ORIGIN")).unwrap();
    let case = tmp.path().join("rust_parity_run/number-forms");
    fs::create_dir_all(&case).unwrap();
    let forms = NUMBER_FORMS;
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

/// Every `normalize` line that masks decimal numbers (a timing case) is exactly [`NUMBER_MASK`], so no case keeps an
/// older mask that misses exponents (`#e-05`) or a sign (`+#`). Needs nothing from windjammer-ecosystem, so it always
/// runs; the mask's behavior is checked here too, with the same regex engine the gate uses.
#[test]
fn timing_cases_share_the_full_number_mask() {
    let re = regex::Regex::new(NUMBER_MASK).unwrap();
    for f in NUMBER_FORMS {
        assert_eq!(re.replace_all(&format!("\"v\": {f},"), "#"), "\"v\": #,", "{f} escaped the mask");
    }
    let (covered, offenders) = decimal_masks(&root().join("tests/py_ports"));
    assert!(offenders.is_empty(), "decimal masks other than the shared NUMBER_MASK: {offenders:?}");
    for case in
        ["bench_effects_overhead/json-report", "bench_effects_overhead/caps-mode-valid", "rust_parity_run/two-kernels"]
    {
        let want = format!("{case}/normalize");
        assert!(covered.contains(&want), "{want} is not a timing case any more: {covered:?}");
    }
}

/// The `normalize` files under `dir` that mask decimal numbers (a line with `[0-9]` and `\.`), and the lines among
/// them that are not exactly [`NUMBER_MASK`].
fn decimal_masks(dir: &Path) -> (Vec<String>, Vec<String>) {
    let (mut covered, mut offenders) = (Vec::new(), Vec::new());
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|n| n.to_str()) == Some("normalize") {
                let rel = p.strip_prefix(dir).unwrap().display().to_string().replace('\\', "/");
                let text = fs::read_to_string(&p).unwrap();
                let masks: Vec<&str> = text.lines().filter(|l| l.contains("[0-9]") && l.contains("\\.")).collect();
                if !masks.is_empty() {
                    covered.push(rel.clone());
                }
                offenders.extend(masks.into_iter().filter(|l| *l != NUMBER_MASK).map(|l| format!("{rel}: {l}")));
            }
        }
    }
    (covered, offenders)
}

/// Must-fail for the scan above: the masks the timing cases used before t-9568c1 (exponent-blind, or sign-blind) are
/// flagged; the shared mask and masks of other things (integer counts, file names) are not.
#[test]
fn the_decimal_mask_scan_flags_an_older_mask() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plant = |case: &str, text: &str| {
        let d = tmp.path().join(case);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("normalize"), text).unwrap();
    };
    plant("p/exponent-blind", "[-+]?[0-9]+\\.[0-9]+\n");
    plant(
        "p/sign-blind",
        "-?[0-9]+(?:\\.[0-9]+)?[eE][-+]?[0-9]+|-?[0-9]+\\.[0-9]+|-?\\b(?:[Ii]nf(?:inity)?|NaN|nan)\\b\n",
    );
    plant("p/shared", &format!("{NUMBER_MASK}\n\"source\": \"[^\"]*\"\n"));
    plant("p/counts", "[0-9]+\nscripts/spec_check\\.sh\n");
    let (covered, mut offenders) = decimal_masks(tmp.path());
    offenders.sort();
    assert_eq!(covered.len(), 3, "{covered:?}");
    assert_eq!(offenders.len(), 2, "{offenders:?}");
    assert!(offenders[0].starts_with("p/exponent-blind/normalize: "), "{offenders:?}");
    assert!(offenders[1].starts_with("p/sign-blind/normalize: "), "{offenders:?}");
}

/// The mask lives in each case's `normalize` file, applied to what the port printed. A digit mask inside a `cmd`
/// (`sed`, `perl`, `awk`, `tr`) runs first and hides forms it does not know (`#e-05`), so no case may carry one.
#[test]
fn no_case_masks_numbers_inside_its_cmd() {
    let offenders = cmds_masking_numbers(&root().join("tests/py_ports"));
    assert!(offenders.is_empty(), "digit mask inside cmd (use a `normalize` file): {offenders:?}");
}

/// Every `cmd` / `cmd.record` under `dir` that names a text-rewriting tool (`sed`, `perl`, `awk` or `tr`, as a whole
/// word) and also a digit class in any spelling (`0-9` as in `[0-9]`, `[0-9.]`, `[-+]?[0-9]`, `tr -d 0-9`;
/// `[:digit:]`; `\d`): such a mask runs before `normalize` and hides number forms it does not know (`#e-14`).
fn cmds_masking_numbers(dir: &Path) -> Vec<String> {
    const TOOLS: [&str; 4] = ["sed", "perl", "awk", "tr"];
    const DIGIT_CLASSES: [&str; 3] = ["0-9", "[:digit:]", "\\d"];
    let mut offenders = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if matches!(p.file_name().and_then(|n| n.to_str()), Some("cmd" | "cmd.record")) {
                let text = fs::read_to_string(&p).unwrap();
                let names_tool =
                    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| TOOLS.contains(&w));
                if names_tool && DIGIT_CLASSES.iter().any(|c| text.contains(c)) {
                    offenders.push(p.strip_prefix(dir).unwrap().display().to_string().replace('\\', "/"));
                }
            }
        }
    }
    offenders.sort();
    offenders
}

/// Must-fail for the scan above. The json-report `cmd` as it stood when `overhead_pct` flaked (t-9568c1) used a
/// `[-+]?`-prefixed mask that the old literal `s/[0-9]` search missed; the other plants are the usual spellings of
/// the same mask in each tool. Every one must be flagged. A path substitution (`s#@W@#...#g`, as the coverage_report
/// cases do), a plain `cat` and words that merely contain a tool name (`used`, `parsed`) must not be.
#[test]
fn the_cmd_mask_scan_flags_every_digit_mask_spelling() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plant = |case: &str, cmd: &str| {
        let d = tmp.path().join(case);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("cmd"), cmd).unwrap();
        fs::write(d.join("cmd.record"), cmd).unwrap();
    };
    let flagged = [
        ("bench_effects_overhead/json-report", "$WJ run $ALLOW $SCRIPTS/bench_effects_overhead.wj --wj $W/bin/fakewj --runs 2 --max-load 100000 --json out.json; sed -E \"s/[-+]?[0-9]+\\.[0-9]+/#/g\" out.json; rm -f out.json\n"),
        ("m/sed-dot-class", "$WJ run x.wj | sed -E 's/[0-9.]+/#/g'\n"),
        ("m/sed-float-class", "$WJ run x.wj | sed -E 's/[0-9eE.+-]+/#/g'\n"),
        ("m/sed-posix-class", "$WJ run x.wj | sed -E 's/[[:digit:]]+/#/g'\n"),
        ("m/perl", "$WJ run x.wj | perl -pe 's/\\d+/#/g'\n"),
        ("m/awk", "$WJ run x.wj | awk '{gsub(/[0-9]+/,\"#\")}1'\n"),
        ("m/tr", "$WJ run x.wj | tr -d 0-9\n"),
    ];
    for (case, cmd) in flagged {
        plant(case, cmd);
    }
    let mut want: Vec<String> =
        flagged.iter().flat_map(|(c, _)| [format!("{c}/cmd"), format!("{c}/cmd.record")]).collect();
    want.sort();
    assert_eq!(cmds_masking_numbers(tmp.path()), want, "every digit-mask spelling must be flagged");
    plant("bench_effects_overhead/json-report", "cat out.json\n");
    plant("m/sed-dot-class", "D0=$(pwd -P); sed \"s#@W@#$D0#g\" export.in.json > export.json; cat export.json\n");
    plant("m/sed-float-class", "$WJ run used.wj --parsed 0-9 | cat\n");
    for (case, _) in &flagged[3..] {
        fs::remove_dir_all(tmp.path().join(case)).unwrap();
    }
    assert!(cmds_masking_numbers(tmp.path()).is_empty(), "a path substitution, a cat or `used`/`parsed` is not a mask");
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
