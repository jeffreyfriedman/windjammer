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

//! The interpreter performance gate's own fixtures (`bench/interp/probes/fixtures.wj`) run on every merge. Each row of
//! `fixtures/manifest.tsv` states the verdict the gate (`kernels.wj`) must give a recorded input: its exit status and a
//! line of its output. A row whose verdict flips (the gate passes what it must fail, or the reverse, including the raise
//! ratchet of `--merge-spreads`) prints `BAD  <name>`, and this test fails with that name. The runner is the same
//! interpreted program a person runs by hand, so the test and the hand run cannot drift apart.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/exec_copy.rs"]
mod exec_copy;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The fixture names of the manifest, in order (rows start with the name; `#` lines are comments).
fn manifest_names() -> Vec<String> {
    let text = std::fs::read_to_string(root().join("bench/interp/probes/fixtures/manifest.tsv")).expect("manifest");
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').next().unwrap().to_string())
        .collect()
}

#[test]
fn every_probe_gate_fixture_keeps_its_verdict() {
    let names = manifest_names();
    assert!(names.len() >= 38, "the manifest holds {} fixtures; it may only grow", names.len());
    let out = Command::new(WJ)
        .args(["run", "--allow", "process", "--allow", "fs.read=**", "bench/interp/probes/fixtures.wj", "--", WJ])
        .current_dir(root())
        .env_remove("WJ_AGENT")
        .env("WJ_NO_STALE_WARN", "1")
        .output()
        .expect("run fixtures.wj");
    let err = String::from_utf8_lossy(&out.stderr);
    let all = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), err);
    let bad: Vec<&str> = err.lines().filter(|l| l.starts_with("BAD ")).collect();
    assert!(bad.is_empty(), "fixtures flipped:\n{}\n\nfull output:\n{}", bad.join("\n"), all);
    for n in &names {
        assert!(err.lines().any(|l| l.trim_end() == format!("ok   {n}")), "fixture {n} did not report ok\n{all}");
    }
    assert_eq!(out.status.code(), Some(0), "fixtures.wj exit status\n{all}");
}

/// A recorded binary is named by its file name alone, with a bare digest, whichever separator its path uses. The binary
/// here sits at `<temp>/a\b-wj.exe`: on Windows that is directory `a`, file `b-wj.exe`; elsewhere one file whose name holds
/// a backslash. Either way the provenance lines must read `# <64 hex digits>  b-wj.exe` (sha256sum marks such a name with
/// a `\` before the digest, and a split on `/` alone would keep `a\`).
#[test]
fn provenance_lines_name_the_binary_by_its_file_name_whatever_the_separator() {
    let tmp = tempfile::TempDir::new().expect("temp dir");
    std::fs::create_dir_all(tmp.path().join("a")).expect("dir a");
    let bin = tmp.path().join("a\\b-wj.exe");
    exec_copy::copy_executable(Path::new(WJ), &bin);
    let bin = bin.to_string_lossy().to_string();
    let out = Command::new(WJ)
        .args(["run", "--allow", "process", "--allow", "fs.read=**", "bench/interp/probes/kernels.wj", "--"])
        .args([&bin, &bin])
        .args(["--kernels", "nbody", "--sizes", "1x", "--time-only", "--base", "bench/interp/probes/fixtures/gate-nospread.tsv"])
        .current_dir(root())
        .env_remove("WJ_AGENT")
        .env("WJ_NO_STALE_WARN", "1")
        .output()
        .expect("run kernels.wj");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let all = format!("{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<&str> =
        stdout.lines().filter(|l| l.starts_with("# ") && !l.starts_with("# Ir") && !l.starts_with("# FAIL")).collect();
    assert_eq!(lines.len(), 2, "one provenance line per binary\n{all}");
    for l in lines {
        let w: Vec<&str> = l.split_whitespace().collect();
        assert!(
            w.len() == 3 && w[1].len() == 64 && w[1].chars().all(|c| c.is_ascii_hexdigit()) && w[2] == "b-wj.exe",
            "provenance line `{l}`, wanted `# <64 hex digits>  b-wj.exe`\n{all}"
        );
    }
}
