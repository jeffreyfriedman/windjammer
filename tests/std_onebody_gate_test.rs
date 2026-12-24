//! One meaning, one implementation: `scripts/wj/std_onebody_gate.wj` counts every std function that has both a
//! windjammer-runtime body and an interpreter native with logic, and ratchets the count down to 0.
//!
//! `repo_baseline_holds` runs the gate on this checkout (ledgers: tests/ledgers/std_onebody_{baseline,primitives}.txt).
//! The other tests are must-fail fixtures on a throwaway tree: a planted duplicate with logic is counted, a removed
//! baseline entry whose duplicate still exists fails, a grown or stale entry fails, a primitive needs a reason.
//! Bodies are measured in significant tokens, not lines: the `format_*` and `real_statement_*` tests pin that a
//! rustfmt-style rewrap (line breaks, trailing commas, braces around a closure body), a comment or a string's text
//! cannot move a body past its baseline, while one real added statement does.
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
    let with = ledger(t.path(), "with.txt", "m::dup | 1000\n");
    let (ok, out) = gate(&eco, t.path(), &with, &p);
    assert!(ok, "a recorded duplicate passes: {out}");
    let without = ledger(t.path(), "without.txt", "# entry removed\n");
    let (ok, out) = gate(&eco, t.path(), &without, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

const NATIVE_PATH: &str = "src/interpreter/builtins/m.rs";

/// The size the gate measures for the planted `m::dup` (interpreter body + runtime body), read from the NEW row.
fn planted_size(eco: &Path, t: &Path) -> usize {
    let b = ledger(t, "measure_baseline.txt", "");
    let p = ledger(t, "measure_prims.txt", "");
    let (_, out) = gate(eco, t, &b, &p);
    let at = out.find("NEW duplicate with logic: m::dup (").expect(&out) + "NEW duplicate with logic: m::dup (".len();
    out[at..].split_whitespace().next().unwrap().parse().expect(&out)
}

fn set_native(t: &Path, body: &str) {
    fs::write(t.join(NATIVE_PATH), body).unwrap();
}

#[test]
fn format_only_changes_do_not_move_a_body_past_its_baseline() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let size = planted_size(&eco, t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "baseline at the measured size passes: {out}");
    // the rustfmt-style expansion: every call split over lines, trailing commas, braces around the closure body and a
    // `;`-less tail turned into a block
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\n        \"m::dup\",\n        |_, a| {\n            let x = int(\n                &a,\n                0,\n            )?;\n            let b = (\n                x + 1\n            ) * 2;\n            Ok(Value::int(\n                b - 2,\n            ))\n        },\n    );\n}\n",
    );
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "an expanded body is the same size: {out}");
    // and the reverse: the whole body squeezed onto one line
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) { r.func(\"m::dup\", |_, a| { let x = int(&a, 0)?; let b = (x + 1) * 2; Ok(Value::int(b - 2)) }); }\n",
    );
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "a squeezed body is the same size: {out}");
    // comments and the text of a string literal are not logic
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        // a long explanation\n        let x = int(&a, 0)?;\n        /* more */\n        let b = (x + 1) * 2;\n        Ok(Value::int(b - 2))\n    });\n}\n",
    );
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "comments do not count: {out}");
}

#[test]
fn one_real_added_statement_grows_a_body_and_fails() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let size = planted_size(&eco, t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        let x = int(&a, 0)?;\n        let b = (x + 1) * 2;\n        let c = b + 0;\n        Ok(Value::int(c - 2))\n    });\n}\n",
    );
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
    // a real statement in the runtime body grows the pair too
    set_native(t.path(), &fs::read_to_string(t.path().join(NATIVE_PATH)).unwrap().replace("let c = b + 0;\n        ", "").replace("c - 2", "b - 2"));
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "{out}");
    fs::write(
        t.path().join("crates/windjammer-runtime/src/m.rs"),
        "pub fn dup(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    let c = b + 0;\n    c - 2\n}\n",
    )
    .unwrap();
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
}

#[test]
fn a_new_real_duplicate_is_new_even_next_to_recorded_ones() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let size = planted_size(&eco, t.path());
    // a second declared std function with a runtime body and a native that has real logic
    fs::write(t.path().join("std/m.wj"), "fn dup(x: int) -> int {\n}\nfn extra(x: int) -> int {\n}\n").unwrap();
    fs::write(
        t.path().join("crates/windjammer-runtime/src/m.rs"),
        "pub fn dup(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b - 2\n}\npub fn extra(x: i64) -> i64 {\n    let y = x * 3;\n    y + 1\n}\n",
    )
    .unwrap();
    let native = fs::read_to_string(t.path().join(NATIVE_PATH)).unwrap();
    set_native(
        t.path(),
        &native.replace("}\n", "    r.func(\"m::extra\", |_, a| {\n        let x = int(&a, 0)?;\n        let y = x * 3;\n        Ok(Value::int(y + 1))\n    });\n}\n"),
    );
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::extra"), "{out}");
    assert!(!out.contains("GREW"), "{out}");
}

#[test]
fn string_text_counts_so_a_grown_string_fails_but_a_reflowed_one_does_not() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let with_sql = |sql: &str, wrap: bool| {
        let call = if wrap {
            format!("run(\n            &x,\n            \"{sql}\",\n        )?")
        } else {
            format!("run(&x, \"{sql}\")?")
        };
        format!(
            "pub fn register(r: &mut Registry) {{\n    r.func(\"m::dup\", |_, a| {{\n        let x = int(&a, 0)?;\n        let b = {call};\n        Ok(Value::int(b - 2))\n    }});\n}}\n"
        )
    };
    set_native(t.path(), &with_sql("SELECT id, name FROM t WHERE id = ?", false));
    let size = planted_size(&eco, t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "{out}");
    // the same string and call, rewrapped: same size
    set_native(t.path(), &with_sql("SELECT id, name FROM t WHERE id = ?", true));
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "a reflowed body with a string is the same size: {out}");
    // a multi-line string that grew by real text
    set_native(
        t.path(),
        &with_sql("SELECT id, name FROM t WHERE id = ?\n        AND deleted = 0\n        ORDER BY name", false),
    );
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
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
