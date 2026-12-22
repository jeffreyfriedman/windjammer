//! One meaning, one implementation: `scripts/wj/std_onebody_gate.wj` counts every std function that has both a
//! windjammer-runtime body and an interpreter native with logic, and ratchets the count down to 0.
//!
//! `repo_baseline_holds` runs the gate on this checkout (ledgers: tests/ledgers/std_onebody_{baseline,primitives}.txt).
//! The other tests are must-fail fixtures on a throwaway tree: a planted duplicate with logic is counted, a removed
//! baseline entry whose duplicate still exists fails, a grown or stale entry fails, a primitive needs a reason.
//! The script resolves packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or a checkout at the repository root);
//! without it the tests skip and say so.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ecosystem() -> Option<PathBuf> {
    let at_root = repo().join("windjammer-ecosystem");
    let candidates = [std::env::var_os("WJ_ECOSYSTEM").map(PathBuf::from), Some(at_root)];
    let found = candidates.into_iter().flatten().find(|p| p.join("packages").is_dir());
    if found.is_none() {
        eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
    }
    found
}

/// Run the gate on `root` with the given ledgers; returns (success, stdout + stderr).
fn gate(eco: &Path, root: &Path, baseline: &Path, prims: &Path) -> (bool, String) {
    let script = repo().join("scripts/wj/std_onebody_gate.wj");
    let grant = |p: &Path| format!("{}/**", p.canonicalize().unwrap().display());
    let out = Command::new(WJ)
        .args(["run", "--interpret"])
        .args(["--allow", &format!("fs.read={}", grant(root))])
        .args(["--allow", &format!("fs.read={}", grant(baseline.parent().unwrap()))])
        .args(["--allow", &format!("fs.read={}", grant(&repo()))])
        .arg(&script)
        .arg("--")
        .arg("--root")
        .arg(root)
        .arg("--baseline")
        .arg(baseline)
        .arg("--primitives")
        .arg(prims)
        .env("WJ_ECOSYSTEM", eco)
        .current_dir(repo())
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A tree with one declared std function `m::dup` whose runtime body and interpreter native both have logic.
fn planted() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let w = |rel: &str, body: &str| {
        let p = t.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    };
    w("std/m.wj", "fn dup(x: int) -> int {\n    // wraps the runtime\n}\n");
    w(
        "crates/windjammer-runtime/src/m.rs",
        "pub fn dup(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b - 2\n}\n",
    );
    w(
        "src/interpreter/builtins/m.rs",
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        let x = int(&a, 0)?;\n        let b = (x + 1) * 2;\n        Ok(Value::int(b - 2))\n    });\n}\n",
    );
    w("docs/std_surface.toml", "");
    t
}

fn ledger(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p
}

#[test]
fn repo_baseline_holds() {
    let Some(eco) = ecosystem() else { return };
    let r = repo();
    let (ok, out) = gate(
        &eco,
        &r,
        &r.join("tests/ledgers/std_onebody_baseline.txt"),
        &r.join("tests/ledgers/std_onebody_primitives.txt"),
    );
    assert!(ok, "{out}");
}

#[test]
fn planted_duplicate_with_logic_is_counted_and_fails() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("1 counted"), "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

#[test]
fn removing_a_baseline_entry_whose_duplicate_still_exists_fails() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    let with = ledger(t.path(), "with.txt", "m::dup | 10\n");
    let (ok, out) = gate(&eco, t.path(), &with, &p);
    assert!(ok, "a recorded duplicate passes: {out}");
    let without = ledger(t.path(), "without.txt", "# entry removed\n");
    let (ok, out) = gate(&eco, t.path(), &without, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

#[test]
fn a_grown_duplicate_fails() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", "m::dup | 3\n");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
}

#[test]
fn a_stale_baseline_entry_fails_so_the_ratchet_only_goes_down() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "m::dup | host primitive\n");
    let b = ledger(t.path(), "baseline.txt", "m::dup | 10\nm::gone | 5\n");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("STALE baseline entry"), "{out}");
}

#[test]
fn a_listed_primitive_is_allowed_but_needs_a_reason() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let b = ledger(t.path(), "baseline.txt", "");
    let listed = ledger(t.path(), "prims.txt", "m::dup | syscall wrapper\n");
    let (ok, out) = gate(&eco, t.path(), &b, &listed);
    assert!(ok, "{out}");
    assert!(out.contains("1 listed primitives, 0 counted"), "{out}");
    let bare = ledger(t.path(), "bare.txt", "m::dup\n");
    let (ok, out) = gate(&eco, t.path(), &b, &bare);
    assert!(!ok, "{out}");
    assert!(out.contains("without a one-line reason"), "{out}");
}

#[test]
fn a_native_without_a_declared_std_function_is_not_a_pair() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    fs::write(t.path().join("std/m.wj"), "fn other(x: int) -> int {\n}\n").unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "{out}");
    assert!(out.contains("0 pairs"), "{out}");
}

/// Both bodies are one call into the shared core (`caps_core::` / `effect_facts::`): one body, not a duplicate.
#[test]
fn bodies_that_both_call_the_shared_core_are_not_duplicates() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    fs::write(t.path().join("crates/windjammer-runtime/src/m.rs"), "pub fn dup(x: i64) -> i64 {\n    crate::caps_core::m::dup(x)\n}\n").unwrap();
    fs::write(
        t.path().join("src/interpreter/builtins/m.rs"),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| Ok(Value::int(crate::ir::effect_facts::m::dup(int(&a, 0)?))));\n}\n",
    )
    .unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "{out}");
    assert!(out.contains("0 counted, 1 delegating"), "{out}");
}

/// Logic put back into the interpreter registration (next to the shared call) is a duplicate again.
#[test]
fn logic_beside_the_shared_call_in_one_body_is_still_counted() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    fs::write(t.path().join("crates/windjammer-runtime/src/m.rs"), "pub fn dup(x: i64) -> i64 {\n    crate::caps_core::m::dup(x)\n}\n").unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}
