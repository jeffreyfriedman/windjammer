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
    feature = "integration_tests",
))]

//! Gap programs of the drift corpus (docs/drift/findings.md, section P) that the ledger cannot hold: one needs two
//! files, and one is refused today and must stay refused.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// Exit success, and what was printed (stdout, then stderr).
fn wj(args: &[&str], file: &Path) -> (bool, String, String) {
    let out = Command::new(WJ)
        .args(args)
        .arg(file)
        .current_dir(file.parent().unwrap())
        .output()
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

/// `split(..).len()` where the check knows the receiver: a local. Every mode refuses it with WJ0035, so no program can
/// count on the interpreter's list. The same call on a field is not refused yet: `repros/gap_split_len.wj`.
#[test]
fn split_len_on_a_local_is_refused_in_every_mode() {
    let dir = tempfile::tempdir().unwrap();
    for (i, body) in [
        "println(line.split(\"|\").len())",
        "let parts = line.split(\"|\")\n    println(parts.len())",
    ]
    .iter()
    .enumerate()
    {
        let file = dir.path().join(format!("local{i}.wj"));
        let program = format!("fn main() {{\n    let line = \"a|b|c\"\n    {body}\n}}\n");
        fs::write(&file, program).unwrap();
        for args in [
            &["check"][..],
            &["run", "--interpret"],
            &["run", "--compiled"],
        ] {
            let (ok, stdout, stderr) = wj(args, &file);
            let said = format!("{stdout}{stderr}");
            assert!(!ok && said.contains("WJ0035"), "{args:?} {body}:\n{said}");
        }
    }
}

/// `repro_packages/jit_sibling_helper`: a hot loop that calls a function of a sibling file, which calls its own private
/// helpers. Every mode prints 400, except that machine code still stops on a helper it left out. When that
/// is fixed the last run prints 400 too, and the second arm can go.
#[test]
fn a_helper_of_a_sibling_file_in_a_hot_loop() {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/drift_corpus/repro_packages/jit_sibling_helper");
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    for f in ["wj.toml", "src/main.wj", "src/helper.wj"] {
        fs::copy(from.join(f), dir.path().join(f)).unwrap();
    }
    let main = dir.path().join("src/main.wj");
    for args in [
        &["run", "--interpret", "--engine", "walker"][..],
        &["run", "--interpret", "--no-jit"],
        &["run", "--compiled"],
    ] {
        let (ok, stdout, stderr) = wj(args, &main);
        assert!(ok, "{args:?}:\n{stdout}{stderr}");
        assert_eq!(stdout, "400\n", "{args:?}");
    }
    let (ok, stdout, stderr) = wj(&["run", "--interpret"], &main);
    match ok {
        true => assert_eq!(stdout, "400\n"),
        false => assert!(
            stderr.contains("can't resolve symbol wj_floor_div") && stdout.is_empty(),
            "a new failure of machine code:\n{stdout}{stderr}"
        ),
    }
}
