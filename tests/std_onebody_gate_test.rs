//! One meaning, one implementation: `scripts/wj/std_onebody_gate.wj` counts every std function that has both a
//! windjammer-runtime body and an interpreter native with logic, and ratchets the count down to 0.
//!
//! `repo_baseline_holds` runs the gate on this checkout (ledgers: tests/ledgers/std_onebody_{baseline,primitives}.txt).
//! The other tests are must-fail fixtures on a throwaway tree: a planted duplicate with logic is counted, a removed
//! baseline entry whose duplicate still exists fails, a grown or stale entry fails, a primitive needs a reason.
//! `the_gate_selftest_plants_go_red` runs the script's own `--selftest`: the shared-core plants (logic in either
//! adapter, an interpreter-local copy of a `_core` module, logic in a listed conversion, and the rest) must each fail, and the clean shape must pass.
//! The script resolves packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or a checkout at the repository root);
//! without it the ledger fixtures skip and say so, and `the_gate_selftest_plants_go_red` fails (set WJ_ECOSYSTEM).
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
    let candidates = [
        std::env::var_os("WJ_ECOSYSTEM").map(PathBuf::from),
        Some(at_root),
    ];
    let found = candidates
        .into_iter()
        .flatten()
        .find(|p| p.join("packages").is_dir());
    if found.is_none() {
        eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
    }
    found
}

/// Run the gate on `root` with the given ledgers; returns (success, stdout + stderr).
fn gate(eco: &Path, root: &Path, baseline: &Path, prims: &Path) -> (bool, String) {
    gate_with(eco, root, baseline, prims, false)
}

/// `gate`, with `--write` (and the right to write next to the baseline) when `write` is set.
fn gate_with(
    eco: &Path,
    root: &Path,
    baseline: &Path,
    prims: &Path,
    write: bool,
) -> (bool, String) {
    let script = repo().join("scripts/wj/std_onebody_gate.wj");
    let grant = |p: &Path| format!("{}/**", p.canonicalize().unwrap().display());
    let mut cmd = Command::new(WJ);
    cmd.args(["run", "--interpret"]);
    if write {
        let dir = grant(baseline.parent().unwrap());
        cmd.args(["--allow", &format!("fs.write={dir}")]);
    }
    let out = cmd
        .args(["--allow", &format!("fs.read={}", grant(root))])
        .args([
            "--allow",
            &format!("fs.read={}", grant(baseline.parent().unwrap())),
        ])
        .args(["--allow", &format!("fs.read={}", grant(&repo()))])
        .arg(&script)
        .arg("--")
        .arg("--root")
        .arg(root)
        .arg("--baseline")
        .arg(baseline)
        .arg("--primitives")
        .arg(prims)
        .args(write.then_some("--write"))
        .env("WJ_ECOSYSTEM", eco)
        .current_dir(repo())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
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
    w(
        "std/m.wj",
        "fn dup(x: int) -> int {\n    // wraps the runtime\n}\n",
    );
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

/// An added or raised entry cites the tracker item that will remove it; the size still counts and `--write` keeps the id.
#[test]
fn a_baseline_entry_may_cite_one_tracker_id() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    for (entry, needle) in [
        ("m::dup | 10 | t-1a2b3c\n", "std_onebody_gate: ok"),
        ("m::dup | 3 | t-1a2b3c\n", "GREW: m::dup"),
        ("m::dup | 10 | later\n", "not one tracker id"),
    ] {
        let b = ledger(t.path(), "baseline.txt", entry);
        let (ok, out) = gate(&eco, t.path(), &b, &p);
        assert_eq!(ok, needle.ends_with("ok"), "{entry}: {out}");
        assert!(out.contains(needle), "{entry}: {out}");
    }
    let b = ledger(t.path(), "baseline.txt", "m::dup | 99 | t-1a2b3c\n");
    let (ok, out) = gate_with(&eco, t.path(), &b, &p, true);
    assert!(ok, "{out}");
    let written = fs::read_to_string(&b).unwrap();
    let line = written.lines().find(|l| l.starts_with("m::dup")).unwrap();
    assert!(
        line.ends_with(" | t-1a2b3c") && !line.contains("99"),
        "{written}"
    );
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

/// `planted()` with the logic of `m::dup` moved to `m_core/mod.rs`; `runtime` and `native` are the two adapter bodies.
fn shared(runtime: &str, native: &str) -> tempfile::TempDir {
    let t = planted();
    let rt = t.path().join("crates/windjammer-runtime/src");
    fs::create_dir_all(rt.join("m_core")).unwrap();
    fs::write(
        rt.join("m_core/mod.rs"),
        "pub fn dup(x: i64) -> i64 {\n    (x + 1) * 2 - 2\n}\n",
    )
    .unwrap();
    fs::write(
        rt.join("m.rs"),
        format!("pub fn dup(x: i64) -> i64 {{\n{runtime}}}\n"),
    )
    .unwrap();
    fs::write(
        t.path().join("src/interpreter/builtins/m.rs"),
        format!("pub fn register(r: &mut Registry) {{\n    r.func(\"m::dup\", |_, a| {{\n{native}    }});\n}}\n"),
    )
    .unwrap();
    // both engines compile the one core file: the runtime declares it, the interpreter includes it by #[path] in a
    // module the crate root reaches, which gives the include its full path `crate::interpreter::m_core`
    fs::write(rt.join("lib.rs"), "pub mod m;\npub mod m_core;\n").unwrap();
    fs::write(t.path().join("src/lib.rs"), "pub mod interpreter;\n").unwrap();
    fs::write(
        t.path().join("src/interpreter/mod.rs"),
        "pub mod builtins;\npub mod value;\n#[path = \"../../crates/windjammer-runtime/src/m_core/mod.rs\"]\npub(crate) mod m_core;\n",
    )
    .unwrap();
    fs::write(
        t.path().join("src/interpreter/value.rs"),
        "pub enum Value {\n    Int(i64),\n}\n",
    )
    .unwrap();
    fs::write(t.path().join("src/interpreter/builtins/mod.rs"), HELPERS).unwrap();
    fs::create_dir_all(t.path().join("tests/ledgers")).unwrap();
    fs::write(
        t.path().join("tests/ledgers/std_onebody_conversions.txt"),
        "crate::interpreter::builtins::int | argument N as an int\nstd::option::Option::ok_or | None as an error\n<[_]>::get | argument N of the list\n",
    )
    .unwrap();
    t
}

const RUNTIME_CALLS_CORE: &str = "    crate::m_core::dup(x)\n";
const NATIVE_CALLS_CORE: &str = "        Ok(crate::interpreter::value::Value::Int(crate::interpreter::m_core::dup(crate::interpreter::builtins::int(&a, 0)?)))\n";
/// `builtins/mod.rs`: the one listed helper the native uses, a pure conversion.
const HELPERS: &str = "pub mod m;\n\npub(crate) fn int(args: &[i64], i: usize) -> R<&i64> {\n    std::option::Option::ok_or(<[_]>::get(args, i), i)\n}\n";

fn gate_with_empty_ledgers(t: &tempfile::TempDir) -> Option<(bool, String)> {
    let eco = ecosystem()?;
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    Some(gate(&eco, t.path(), &b, &p))
}

#[test]
fn two_thin_adapters_over_one_core_function_are_one_body() {
    let t = shared(RUNTIME_CALLS_CORE, NATIVE_CALLS_CORE);
    let Some((ok, out)) = gate_with_empty_ledgers(&t) else {
        return;
    };
    assert!(ok, "{out}");
    assert!(
        out.contains("0 counted; 1 more share one core body"),
        "{out}"
    );
}

/// Everything short of both bodies calling the same existing core function is still a duplicate.
#[test]
fn a_body_that_does_not_call_the_shared_core_is_still_a_duplicate() {
    let own_logic = "        let b = (int(&a, 0)? + 1) * 2;\n        Ok(Value::int(b - 2))\n";
    let only_a_comment = "        // m_core::dup(x)\n        let b = (int(&a, 0)? + 1) * 2;\n        Ok(Value::int(b - 2))\n";
    let another_function =
        "        Ok(crate::interpreter::value::Value::Int(crate::interpreter::m_core::other(crate::interpreter::builtins::int(&a, 0)?)))\n";
    // two lines, far under any size limit: logic is judged by shape, not by size
    let branch =
        format!("        if int(&a, 0)? == 7 {{ return Ok(Value::int(0)); }}\n{NATIVE_CALLS_CORE}");
    for (what, native) in [
        ("own logic", own_logic),
        ("a comment", only_a_comment),
        ("another core function", another_function),
        ("a small branch in the adapter", branch.as_str()),
    ] {
        let t = shared(RUNTIME_CALLS_CORE, native);
        let Some((ok, out)) = gate_with_empty_ledgers(&t) else {
            return;
        };
        assert!(!ok, "{what}: {out}");
        assert!(
            out.contains("NEW duplicate with logic: m::dup"),
            "{what}: {out}"
        );
    }
    let t = shared(RUNTIME_CALLS_CORE, NATIVE_CALLS_CORE);
    fs::remove_file(t.path().join("crates/windjammer-runtime/src/m_core/mod.rs")).unwrap();
    let Some((ok, out)) = gate_with_empty_ledgers(&t) else {
        return;
    };
    assert!(
        !ok && out.contains("NEW duplicate with logic: m::dup"),
        "no such core: {out}"
    );
}

/// A listed helper is judged by its declaration and its body: logic inside it, and a local function that takes its name,
/// are both findings although the two adapters still call the one core.
#[test]
fn a_listed_helper_with_logic_or_a_local_double_fails() {
    let logic = HELPERS.replace(
        "    std::option",
        "    if i == 0 { return Ok(&7); }\n    std::option",
    );
    let double = format!(
        "fn int(args: &[i64], i: usize) -> R<i64> {{\n    Ok(7)\n}}\npub fn register(r: &mut Registry) {{\n    r.func(\"m::dup\", |_, a| {{\n{}    }});\n}}\n",
        NATIVE_CALLS_CORE.replace("crate::interpreter::builtins::int(", "int(")
    );
    for (file, body, needles) in [
        (
            "mod.rs",
            logic,
            ["is not a pure conversion: `if`", "int: its body"],
        ),
        (
            "m.rs",
            double,
            [
                "ITEM named after a listed conversion",
                "a call of `int` by a short name",
            ],
        ),
    ] {
        let t = shared(RUNTIME_CALLS_CORE, NATIVE_CALLS_CORE);
        fs::write(t.path().join("src/interpreter/builtins").join(file), body).unwrap();
        let Some((ok, out)) = gate_with_empty_ledgers(&t) else {
            return;
        };
        assert!(!ok, "{file}: {out}");
        for n in needles {
            assert!(out.contains(n), "{file}: {out}");
        }
    }
}

/// The gate's built-in fixtures: every plant must go red and the clean shared-core tree green.
#[test]
fn the_gate_selftest_plants_go_red() {
    let eco = ecosystem().expect(
        "the selftest needs windjammer-ecosystem: set WJ_ECOSYSTEM to a checkout (or clone it at the repository root)",
    );
    // the script builds its trees in the temp directory it is given, which goes away with `dir`
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().canonicalize().unwrap();
    let out = Command::new(WJ)
        .args(["run", "--interpret"])
        .args(["--allow", &format!("fs.read={}/**", tmp.display())])
        .args(["--allow", &format!("fs.write={}/**", tmp.display())])
        .arg(repo().join("scripts/wj/std_onebody_gate.wj"))
        .arg("--selftest")
        .env("WJ_ECOSYSTEM", eco)
        .env("TMPDIR", &tmp)
        .current_dir(repo())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("cases as expected") && !text.contains("NOT as expected"),
        "{text}"
    );
}
