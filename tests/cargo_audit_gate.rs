//! cargo-audit gate (`scripts/cargo_audit_gate.wj`, SECURITY.md, t-bd3b65): every tracked `Cargo.lock` is audited and a
//! vulnerability fails. Run: `cargo test --release --test cargo_audit_gate`.
//!
//! The planted-lock tests need `cargo audit` (cargo-audit 0.23.0) and the RustSec advisory database (network on the
//! first run). Without them they FAIL; they never pass silently. The only way to skip them is to set
//! `WJ_CARGO_AUDIT_TESTS_OPT_OUT=<reason>`, which prints the reason loudly on stderr.

use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn gate(args: &[&str]) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/cargo_audit_gate.wj");
    Command::new(WJ).args(["run", "--allow", "process", "--allow", "fs.read=**"]).arg(script).args(args).output().unwrap()
}

/// `true` when the test may not run (explicit opt-out, announced loudly). A missing tool without the opt-out fails.
fn opted_out(test: &str) -> bool {
    if let Ok(reason) = std::env::var("WJ_CARGO_AUDIT_TESTS_OPT_OUT") {
        eprintln!("!!!!!! SKIPPED {test}: WJ_CARGO_AUDIT_TESTS_OPT_OUT={reason} (the cargo-audit gate is NOT exercised) !!!!!!");
        return true;
    }
    let have = Command::new("cargo").args(["audit", "--version"]).output().map(|o| o.status.success()).unwrap_or(false);
    assert!(have, "cargo-audit is not installed (cargo install cargo-audit --locked --version 0.23.0); set WJ_CARGO_AUDIT_TESTS_OPT_OUT=<reason> to skip loudly");
    false
}

fn git(r: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(r).output().unwrap().status.success(), "git {args:?}");
}

#[test]
fn selftest_classifies_vulnerability_warning_and_no_scan() {
    let o = gate(&["--selftest"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(text(&o).contains("never a pass"), "{}", text(&o));
}

/// A tracked lock pinning smallvec 1.6.0 (RUSTSEC-2021-0003) must turn the gate red, wherever it lives.
#[test]
fn gate_fails_on_a_planted_vulnerable_lock_in_a_subdirectory() {
    if opted_out("gate_fails_on_a_planted_vulnerable_lock_in_a_subdirectory") {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let r = tmp.path();
    git(r, &["init", "-q"]);
    std::fs::create_dir_all(r.join("bench/new")).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_audit/vulnerable-smallvec-1.6.0.lock.fixture");
    std::fs::copy(fixture, r.join("bench/new/Cargo.lock")).unwrap();
    git(r, &["add", "-A"]);
    let o = gate(&[r.to_str().unwrap()]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(t.contains("FAIL  bench/new/Cargo.lock"), "{t}");
    assert!(t.contains("RUSTSEC-2021-0003"), "{t}");
}

/// An untracked lock is not audited (git is the source of truth), and no tracked lock at all is exit 2, never a pass.
#[test]
fn gate_with_no_tracked_lock_is_an_error_not_a_pass() {
    if opted_out("gate_with_no_tracked_lock_is_an_error_not_a_pass") {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let r = tmp.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("Cargo.lock"), "version = 4\n").unwrap();
    let o = gate(&[r.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
}
