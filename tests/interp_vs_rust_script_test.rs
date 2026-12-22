//! `scripts/wj/interp_vs_rust.wj --selftest`: the measurement arithmetic, the figure check (values.*, classes.*, per-workload
//! percents re-derived from the recorded runs) and the `--replay` exit-code contract (0 met, 3 ladder missed, 1 not
//! judged), the last through the real `wj run --interpret ... -- --replay FILE` process on generated files. Three more
//! tests run main() itself on `sort_vec` (the real interpreted run, release build and figure check): the threshold exit,
//! the invalid-run exit and files, and the figure check. Two more pin where main() writes: `--work` is required, and the
//! `file_io` workload writes under it.
//!
//! Interpreted from the repository checkout; it uses packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or checked out at the
//! repository root). Without it the tests skip and say so,
//! or fail when `WJ_REQUIRE_TOOLCHAINS` is set (the repo's convention for missing prerequisites).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ecosystem() -> Option<PathBuf> {
    let dir = match std::env::var("WJ_ECOSYSTEM") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => root().join("windjammer-ecosystem"),
    };
    if dir.join("packages").is_dir() {
        return Some(dir);
    }
    let require = std::env::var("WJ_REQUIRE_TOOLCHAINS")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false);
    assert!(
        !require,
        "windjammer-ecosystem is not available (set WJ_ECOSYSTEM) and WJ_REQUIRE_TOOLCHAINS is set"
    );
    eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
    None
}

/// Runs the script with the grants its header lists; returns (exit code, stdout + stderr).
fn run_script(eco: &Path, work: &Path, args: &[&str]) -> (i32, String) {
    let w = work.display().to_string();
    let mut cmd = Command::new(WJ);
    cmd.args(["run", "--interpret"]);
    for g in [
        format!("fs.read={}/**", eco.display()),
        format!("process={WJ}"),
        "process=cargo".to_string(),
        "process=git".to_string(),
        "process=uname".to_string(),
        "process=hostname".to_string(),
        "process=powershell".to_string(),
        format!("process={w}/bin/ivr_exe"),
        format!("process={w}/bin/ivr_exe.exe"),
        format!("fs.write={w}/**"),
        format!("fs.read={w}/**"),
    ] {
        cmd.args(["--allow", &g]);
    }
    let out = cmd
        .arg("scripts/wj/interp_vs_rust.wj")
        .arg("--")
        .args(args)
        .env("WJ_ECOSYSTEM", eco)
        // the generated project builds in its own target under the work dir, not in this test's cargo target
        .env_remove("CARGO_TARGET_DIR")
        .current_dir(root())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), text)
}

#[test]
fn selftest_and_replay_exit_codes() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-selftest");
    let work = scratch.path().display().to_string();
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &["--selftest", "--wj", WJ, "--work", &work],
    );
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("interp_vs_rust selftest: ok"), "{text}");
    assert!(
        text.contains("through the real --replay process"),
        "the replay subprocess stage did not run:\n{text}"
    );
}

/// main() on the real sort_vec workload: a smoke run is far below the 80% library ladder (interpreted against a release
/// build), so --check-ladder must exit 3 (LADDER_EXIT), after the file is written.
#[test]
fn main_exits_3_when_the_ladder_is_missed() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-main-ladder");
    let work = scratch.path().display().to_string();
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &[
            "--wj",
            WJ,
            "--smoke",
            "--no-node",
            "--only",
            "sort_vec",
            "--check-ladder",
            "--work",
            &work,
        ],
    );
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("LADDER NOT MET"), "{text}");
    assert!(
        scratch.path().join("interp-vs-rust.smoke.json").is_file(),
        "the smoke file was not written:\n{text}"
    );
}

/// A partial (--only) measurement is not a result: exit 1, `<name>.invalid.json` written, the results path never.
#[test]
fn main_invalid_run_writes_only_the_invalid_file_and_exits_1() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-main-invalid");
    let work = scratch.path().display().to_string();
    let out = format!("{work}/r.json");
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &[
            "--wj",
            WJ,
            "--no-node",
            "--only",
            "sort_vec",
            "--runs",
            "1",
            "--out",
            &out,
            "--work",
            &work,
        ],
    );
    assert_eq!(code, 1, "{text}");
    let invalid = scratch.path().join("r.invalid.json");
    assert!(invalid.is_file(), "r.invalid.json was not written:\n{text}");
    assert!(
        !scratch.path().join("r.json").exists(),
        "an invalid run wrote the results path:\n{text}"
    );
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(invalid).unwrap()).unwrap();
    assert_eq!(doc["valid"], serde_json::Value::Bool(false), "{doc}");
    // the producer release_scorecard.wj registers for interp-vs-rust.json (VS_RUST_HARNESS); without it no result is read
    assert_eq!(doc["producer"], "scripts/wj/interp_vs_rust.wj", "{doc}");
}

/// main()'s figure check: a planted wrong written figure (--plant-figure-error halves values.rust_total_s) makes the run
/// invalid and exit 1 with the check's message.
#[test]
fn main_figure_check_failure_exits_1() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-main-figure");
    let work = scratch.path().display().to_string();
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &[
            "--wj",
            WJ,
            "--smoke",
            "--no-node",
            "--only",
            "sort_vec",
            "--plant-figure-error",
            "--work",
            &work,
        ],
    );
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("figure check FAILED"), "{text}");
}

/// Without --work main() stops before it runs anything: there is no shared default directory.
#[test]
fn main_without_work_exits_1() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-main-no-work");
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &["--wj", WJ, "--smoke", "--no-node", "--only", "sort_vec"],
    );
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("--work DIR is required"), "{text}");
}

/// The file_io workload writes under --work, not in the shared OS temp dir. The workload removes its file at the end, so a
/// file planted under that name in the work dir is gone after the run only if the workload used the work dir.
#[test]
fn file_io_workload_writes_under_the_work_dir() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-main-file-io");
    let work = scratch.path().display().to_string();
    let planted = scratch.path().join("wj_ivr_file_io.txt");
    std::fs::write(&planted, "planted\n").unwrap();
    let (code, text) = run_script(
        &eco,
        scratch.path(),
        &[
            "--wj",
            WJ,
            "--smoke",
            "--no-node",
            "--only",
            "file_io",
            "--work",
            &work,
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert!(
        !planted.exists(),
        "file_io did not write under the work dir:\n{text}"
    );
}
