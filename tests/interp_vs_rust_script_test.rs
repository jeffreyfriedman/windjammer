//! `scripts/wj/interp_vs_rust.wj --selftest`: the measurement arithmetic, the figure check (values.*, classes.*, per-workload
//! percents re-derived from the recorded runs) and the `--replay` exit-code contract (0 met, 3 ladder missed, 1 not
//! judged), the last through the real `wj run --interpret ... -- --replay FILE` process on generated files.
//!
//! Interpreted from the repository checkout; it uses packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or checked out at the
//! repository root). Without it the test skips and says so.
#![cfg(unix)]

use std::path::PathBuf;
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
        Some(dir)
    } else {
        eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
        None
    }
}

#[test]
fn selftest_and_replay_exit_codes() {
    let Some(eco) = ecosystem() else { return };
    let scratch = Scratch::new("interp-vs-rust-selftest");
    let work = scratch.path().display().to_string();
    let out = Command::new(WJ)
        .args(["run", "--interpret"])
        .args(["--allow", &format!("fs.read={}/**", eco.display())])
        .args(["--allow", &format!("process={WJ}")])
        .args(["--allow", &format!("fs.write={work}/**")])
        .args(["--allow", &format!("fs.read={work}/**")])
        .arg("scripts/wj/interp_vs_rust.wj")
        .args(["--", "--selftest", "--wj", WJ, "--work", &work])
        .env("WJ_ECOSYSTEM", &eco)
        .current_dir(root())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains("interp_vs_rust selftest: ok"), "{text}");
    assert!(
        text.contains("through the real --replay process"),
        "the replay subprocess stage did not run:\n{text}"
    );
}
