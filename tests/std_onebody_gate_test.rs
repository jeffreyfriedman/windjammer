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
    // what the compiler and the runtime share is a crate that both depend on
    w("Cargo.toml", "[dependencies]\nwindjammer-shared = { path = \"crates/windjammer-runtime/shared\", version = \"1\" }\n");
    w("crates/windjammer-runtime/Cargo.toml", "[dependencies]\nwindjammer-shared = { path = \"shared\", version = \"1\" }\n");
    w("crates/windjammer-runtime/shared/src/lib.rs", "pub mod glob;\n");
    w("crates/windjammer-runtime/shared/src/glob.rs", SHARED_MODULE);
    t
}

/// A module of the shared crate in the planted tree.
const SHARED_MODULE: &str = "pub struct Glob(String);\n\npub fn matches(g: &Glob, s: &str) -> bool {\n    g.0 == s\n}\n\npub fn escape(s: &str) -> String {\n    s.replace('*', \"\\\\*\")\n}\n";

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

/// Must-fail: the compiler and the runtime share one crate. A second copy of one of its modules is caught on either side,
/// under another name and with its bodies changed; so are the old way in (`#[path]` into the other crate), a manifest
/// that takes the crate from the registry only, and a shared crate with nothing in it.
#[test]
fn a_second_copy_of_a_shared_module_fails() {
    let Some(eco) = ecosystem() else { return };
    let run = |plant: &dyn Fn(&Path)| {
        let t = planted();
        plant(t.path());
        let (b, p) = (ledger(t.path(), "baseline.txt", "m::dup | 10\n"), ledger(t.path(), "prims.txt", ""));
        gate(&eco, t.path(), &b, &p)
    };
    let write = |root: &Path, rel: &str, body: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    };
    let (ok, out) = run(&|_| ());
    assert!(ok, "the tree without a plant passes: {out}");

    let drifted = SHARED_MODULE.replace("g.0 == s", "s.starts_with(&g.0)");
    for rel in ["src/ir/patterns.rs", "crates/windjammer-runtime/src/net/patterns.rs"] {
        let (ok, out) = run(&|root| write(root, rel, &drifted));
        assert!(!ok && out.contains("SECOND COPY of a shared module") && out.contains(rel), "{rel}: {out}");
    }
    let (ok, out) = run(&|root| write(root, "src/glob.rs", "#[path = \"../crates/windjammer-runtime/shared/src/glob.rs\"]\nmod glob;\n"));
    assert!(!ok && out.contains("PATH INTO THE OTHER CRATE"), "{out}");
    for manifest in ["Cargo.toml", "crates/windjammer-runtime/Cargo.toml"] {
        let (ok, out) = run(&|root| write(root, manifest, "[dependencies]\nwindjammer-shared = \"1\"\n"));
        assert!(!ok && out.contains("NOT SHARED") && out.contains(manifest), "{manifest}: {out}");
    }
    let (ok, out) = run(&|root| fs::remove_file(root.join("crates/windjammer-runtime/shared/src/glob.rs")).unwrap());
    assert!(!ok && out.contains("NO SHARED CRATE"), "{out}");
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
