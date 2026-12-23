//! One meaning, one implementation: `scripts/wj/std_onebody_gate.wj` counts every std function that has both a
//! windjammer-runtime body and an interpreter native with logic, and ratchets the count down to 0.
//!
//! `repo_baseline_holds` runs the gate on this checkout (ledgers: tests/ledgers/std_onebody_{baseline,primitives}.txt).
//! The other tests are must-fail fixtures on a throwaway tree: a planted duplicate with logic is counted, a removed
//! baseline entry whose duplicate still exists fails, a grown or stale entry fails, a primitive needs a reason.
//! `the_gate_selftest_plants_go_red` runs the script's own `--selftest`: the shared-core plants (logic in either
//! adapter, an interpreter-local copy of a `_core` module, logic in a listed conversion, and the rest) must each fail, and the clean shape must pass.
//! They run a copy of the script outside scripts/wj, so none of them needs the windjammer-ecosystem packages.
//! Bodies are measured in significant tokens, not lines: the `format_*` and `real_statement_*` tests pin that a
//! rustfmt-style rewrap (line breaks, trailing commas, braces around a closure body), a comment or a string's text
//! cannot move a body past its baseline, while one real added statement does.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A copy of the gate script in `dir`, to run from there. Next to `scripts/wj/wj.toml` the script would need the
/// windjammer-ecosystem packages that manifest names for the other scripts; it imports only `std`, so on its own it runs
/// on every machine and no test here has a reason to skip.
fn script_in(dir: &Path) -> PathBuf {
    let own = dir.join("std_onebody_gate.wj");
    fs::copy(repo().join("scripts/wj/std_onebody_gate.wj"), &own).unwrap();
    own
}

/// Run the gate on `root` with the given ledgers; returns (success, stdout + stderr).
fn gate(root: &Path, baseline: &Path, prims: &Path) -> (bool, String) {
    gate_with(root, baseline, prims, false)
}

/// `gate`, with `--write` (and the right to write next to the baseline) when `write` is set.
fn gate_with(root: &Path, baseline: &Path, prims: &Path, write: bool) -> (bool, String) {
    let home = tempfile::tempdir().unwrap();
    let script = script_in(home.path());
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
    let r = repo();
    let (ok, out) = gate(
        &r,
        &r.join("tests/ledgers/std_onebody_baseline.txt"),
        &r.join("tests/ledgers/std_onebody_primitives.txt"),
    );
    assert!(ok, "{out}");
}

#[test]
fn planted_duplicate_with_logic_is_counted_and_fails() {
    let t = planted();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("1 counted"), "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

#[test]
fn removing_a_baseline_entry_whose_duplicate_still_exists_fails() {
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    let with = ledger(t.path(), "with.txt", "m::dup | 1000\n");
    let (ok, out) = gate(t.path(), &with, &p);
    assert!(ok, "a recorded duplicate passes: {out}");
    let without = ledger(t.path(), "without.txt", "# entry removed\n");
    let (ok, out) = gate(t.path(), &without, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

const NATIVE_PATH: &str = "src/interpreter/builtins/m.rs";

/// The size the gate measures for the planted `m::dup` (interpreter body + runtime body), read from the NEW row.
fn planted_size(t: &Path) -> usize {
    let b = ledger(t, "measure_baseline.txt", "");
    let p = ledger(t, "measure_prims.txt", "");
    let (_, out) = gate(t, &b, &p);
    let at = out.find("NEW duplicate with logic: m::dup (").expect(&out) + "NEW duplicate with logic: m::dup (".len();
    out[at..].split_whitespace().next().unwrap().parse().expect(&out)
}

fn set_native(t: &Path, body: &str) {
    fs::write(t.join(NATIVE_PATH), body).unwrap();
}

#[test]
fn format_only_changes_do_not_move_a_body_past_its_baseline() {
    let t = planted();
    let size = planted_size(t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "baseline at the measured size passes: {out}");
    // the rustfmt-style expansion: every call split over lines, trailing commas, braces around the closure body and a
    // `;`-less tail turned into a block
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\n        \"m::dup\",\n        |_, a| {\n            let x = int(\n                &a,\n                0,\n            )?;\n            let b = (\n                x + 1\n            ) * 2;\n            Ok(Value::int(\n                b - 2,\n            ))\n        },\n    );\n}\n",
    );
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "an expanded body is the same size: {out}");
    // and the reverse: the whole body squeezed onto one line
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) { r.func(\"m::dup\", |_, a| { let x = int(&a, 0)?; let b = (x + 1) * 2; Ok(Value::int(b - 2)) }); }\n",
    );
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "a squeezed body is the same size: {out}");
    // comments and the text of a string literal are not logic
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        // a long explanation\n        let x = int(&a, 0)?;\n        /* more */\n        let b = (x + 1) * 2;\n        Ok(Value::int(b - 2))\n    });\n}\n",
    );
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "comments do not count: {out}");
}

#[test]
fn one_real_added_statement_grows_a_body_and_fails() {
    let t = planted();
    let size = planted_size(t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    set_native(
        t.path(),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        let x = int(&a, 0)?;\n        let b = (x + 1) * 2;\n        let c = b + 0;\n        Ok(Value::int(c - 2))\n    });\n}\n",
    );
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
    // a real statement in the runtime body grows the pair too
    set_native(t.path(), &fs::read_to_string(t.path().join(NATIVE_PATH)).unwrap().replace("let c = b + 0;\n        ", "").replace("c - 2", "b - 2"));
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "{out}");
    fs::write(
        t.path().join("crates/windjammer-runtime/src/m.rs"),
        "pub fn dup(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    let c = b + 0;\n    c - 2\n}\n",
    )
    .unwrap();
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
}

#[test]
fn a_new_real_duplicate_is_new_even_next_to_recorded_ones() {
    let t = planted();
    let size = planted_size(t.path());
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
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::extra"), "{out}");
    assert!(!out.contains("GREW"), "{out}");
}

#[test]
fn string_text_counts_so_a_grown_string_fails_but_a_reflowed_one_does_not() {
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
    let size = planted_size(t.path());
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", &format!("m::dup | {size}\n"));
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "{out}");
    // the same string and call, rewrapped: same size
    set_native(t.path(), &with_sql("SELECT id, name FROM t WHERE id = ?", true));
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(ok, "a reflowed body with a string is the same size: {out}");
    // a multi-line string that grew by real text
    set_native(
        t.path(),
        &with_sql("SELECT id, name FROM t WHERE id = ?\n        AND deleted = 0\n        ORDER BY name", false),
    );
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
}

#[test]
fn a_grown_duplicate_fails() {
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    let b = ledger(t.path(), "baseline.txt", "m::dup | 3\n");
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("GREW: m::dup"), "{out}");
}

/// An added or raised entry cites the tracker item that will remove it; the size still counts and `--write` keeps the id.
#[test]
fn a_baseline_entry_may_cite_one_tracker_id() {
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "");
    for (entry, needle) in [
        ("m::dup | 1000 | t-1a2b3c\n", "std_onebody_gate: ok"),
        ("m::dup | 3 | t-1a2b3c\n", "GREW: m::dup"),
        ("m::dup | 1000 | later\n", "not one tracker id"),
    ] {
        let b = ledger(t.path(), "baseline.txt", entry);
        let (ok, out) = gate(t.path(), &b, &p);
        assert_eq!(ok, needle.ends_with("ok"), "{entry}: {out}");
        assert!(out.contains(needle), "{entry}: {out}");
    }
    let b = ledger(t.path(), "baseline.txt", "m::dup | 99 | t-1a2b3c\n");
    let (ok, out) = gate_with(t.path(), &b, &p, true);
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
    let t = planted();
    let p = ledger(t.path(), "prims.txt", "m::dup | host primitive\n");
    let b = ledger(t.path(), "baseline.txt", "m::dup | 1000\nm::gone | 5\n");
    let (ok, out) = gate(t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("STALE baseline entry"), "{out}");
}

#[test]
fn a_listed_primitive_is_allowed_but_needs_a_reason() {
    let t = planted();
    let b = ledger(t.path(), "baseline.txt", "");
    let listed = ledger(t.path(), "prims.txt", "m::dup | syscall wrapper\n");
    let (ok, out) = gate(t.path(), &b, &listed);
    assert!(ok, "{out}");
    assert!(out.contains("1 listed primitives, 0 counted"), "{out}");
    let bare = ledger(t.path(), "bare.txt", "m::dup\n");
    let (ok, out) = gate(t.path(), &b, &bare);
    assert!(!ok, "{out}");
    assert!(out.contains("without a one-line reason"), "{out}");
}

#[test]
fn a_native_without_a_declared_std_function_is_not_a_pair() {
    let t = planted();
    fs::write(t.path().join("std/m.wj"), "fn other(x: int) -> int {\n}\n").unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(t.path(), &b, &p);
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

fn gate_with_empty_ledgers(t: &tempfile::TempDir) -> (bool, String) {
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    gate(t.path(), &b, &p)
}

#[test]
fn two_thin_adapters_over_one_core_function_are_one_body() {
    let t = shared(RUNTIME_CALLS_CORE, NATIVE_CALLS_CORE);
    let (ok, out) = gate_with_empty_ledgers(&t);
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
        let (ok, out) = gate_with_empty_ledgers(&t);
        assert!(!ok, "{what}: {out}");
        assert!(
            out.contains("NEW duplicate with logic: m::dup"),
            "{what}: {out}"
        );
    }
    let t = shared(RUNTIME_CALLS_CORE, NATIVE_CALLS_CORE);
    fs::remove_file(t.path().join("crates/windjammer-runtime/src/m_core/mod.rs")).unwrap();
    let (ok, out) = gate_with_empty_ledgers(&t);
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
        let (ok, out) = gate_with_empty_ledgers(&t);
        assert!(!ok, "{file}: {out}");
        for n in needles {
            assert!(out.contains(n), "{file}: {out}");
        }
    }
}

/// The gate's built-in fixtures: every plant must go red and the clean shared-core tree green.
#[test]
fn the_gate_selftest_plants_go_red() {
    // the script builds its trees in the temp directory it is given, which goes away with `dir`
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().canonicalize().unwrap();
    let out = Command::new(WJ)
        .args(["run", "--interpret"])
        .args(["--allow", &format!("fs.read={}/**", tmp.display())])
        .args(["--allow", &format!("fs.write={}/**", tmp.display())])
        .args(["--allow", &format!("fs.write={}/**/*.wj", tmp.display())])
        .arg(script_in(&tmp))
        .arg("--selftest")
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
