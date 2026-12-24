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
    // two runtime modules the compiler compiles from the same file: `caps_core` as `ir::effect_facts::model`, which
    // re-exports its `m`, and `rows_core` under its own name
    w("crates/windjammer-runtime/src/lib.rs", "pub mod caps_core;\n#[cfg(feature = \"rows\")]\nmod rows_core;\n");
    w("src/ir/effect_facts/mod.rs", "#[path = \"../../../crates/windjammer-runtime/src/caps_core/mod.rs\"]\npub mod model;\npub use self::model::{kind, m};\n");
    w("src/interpreter/mod.rs", INTERPRETER_MOD);
    t
}

const INTERPRETER_MOD: &str = "// one source\n#[path = \"../../crates/windjammer-runtime/src/rows_core/mod.rs\"]\npub(crate) mod rows_core;\nmod builtins;\n";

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

/// Both bodies are one call into the shared core (`caps_core::` / `effect_facts::`): one body, not a duplicate.
#[test]
fn bodies_that_both_call_the_shared_core_are_not_duplicates() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    fs::write(t.path().join("crates/windjammer-runtime/src/m.rs"), "pub fn dup(x: i64) -> i64 {\n    crate::caps_core::m::dup(x)\n}\n").unwrap();
    fs::write(
        t.path().join("src/interpreter/builtins/m.rs"),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |it, a| Ok(Value::str(crate::ir::effect_facts::m::dup(it.cap_grant()))));\n}\n",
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

fn plant_both(t: &tempfile::TempDir, rt: &str, interp: &str) {
    fs::write(t.path().join("crates/windjammer-runtime/src/m.rs"), rt).unwrap();
    fs::write(t.path().join("src/interpreter/builtins/m.rs"), interp).unwrap();
}

fn run_planted(rt: &str, interp: &str) -> Option<(bool, String)> {
    let eco = ecosystem()?;
    let t = planted();
    plant_both(&t, rt, interp);
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    Some(gate(&eco, t.path(), &b, &p))
}

/// Both sides carry real logic (`let` + `if`) and one incidental shared call each: still a duplicate.
#[test]
fn real_logic_on_both_sides_with_an_incidental_shared_call_is_still_counted() {
    let rt = "pub fn dup(x: i64) -> i64 {\n    let a = crate::caps_core::m::helper(x);\n    if a > 3 {\n        return a - 1;\n    }\n    a + 1\n}\n";
    let interp = "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        let x = crate::ir::effect_facts::m::helper(int(&a, 0)?);\n        if x > 3 {\n            return Ok(Value::int(x - 1));\n        }\n        Ok(Value::int(x + 1))\n    });\n}\n";
    let Some((ok, out)) = run_planted(rt, interp) else { return };
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

/// rustfmt splits the single call across lines on both sides: still one body.
#[test]
fn a_shared_call_split_across_lines_by_rustfmt_is_delegating() {
    let rt = "pub fn dup(x: i64) -> String {\n    crate::caps_core::m::dup(\n        x,\n        crate::caps::installed(),\n    )\n    .to_string_lossy()\n    .to_string()\n}\n";
    let interp = "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |it, a| {\n        Ok(Value::str(\n            crate::ir::effect_facts::m::dup(\n                0,\n                it.cap_grant(),\n            )\n            .to_string_lossy()\n            .to_string(),\n        ))\n    });\n}\n";
    let Some((ok, out)) = run_planted(rt, interp) else { return };
    assert!(ok, "{out}");
    assert!(out.contains("0 counted, 1 delegating"), "{out}");
}

/// A delegating body with a second statement is a body with logic.
#[test]
fn a_delegating_body_with_a_second_statement_is_counted() {
    let rt = "pub fn dup(x: i64) -> i64 {\n    crate::caps_core::m::dup(x)\n}\n";
    let interp = "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        log_it();\n        Ok(Value::str(crate::ir::effect_facts::m::dup(it.cap_grant())))\n    });\n}\n";
    let Some((ok, out)) = run_planted(rt, interp) else { return };
    assert!(!ok, "{out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
}

// ---- rule (c) allowlists: each logic-bearing shape below was once accepted as "delegating" ----

/// A runtime body in the real delegating shape (env::temp_dir): one shared call, the installed grant, a conversion tail.
const RT_DELEGATES: &str =
    "pub fn dup() -> String {\n    crate::caps_core::m::dup(crate::caps::installed()).to_string_lossy().to_string()\n}\n";

/// An interpreter registration of `m::dup` whose closure body is `body`.
fn native(body: &str) -> String {
    format!("pub fn register(r: &mut Registry) {{\n    r.func(\"m::dup\", |it, _| {body});\n}}\n")
}

/// The interpreter side of the real delegating shape.
const INTERP_DELEGATES: &str =
    "Ok(Value::str(crate::ir::effect_facts::m::dup(it.cap_grant()).to_string_lossy().to_string()))";

fn assert_new(rt: &str, interp: &str, what: &str) {
    let Some((ok, out)) = run_planted(rt, interp) else { return };
    assert!(!ok, "{what}: {out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{what}: {out}");
    assert!(out.contains("0 delegating"), "{what}: {out}");
}

/// Every allowlisted shape at once still delegates: `Ok(Value::str(..))`, both core prefixes, the grant accessors, a
/// path, a borrowed field access, number/string/char literals, a trailing comma, `.to_string_lossy().to_string()`, and
/// a second registration in another file that delegates too.
#[test]
fn the_allowlisted_real_shapes_delegate() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    plant_both(
        &t,
        "pub fn dup(x: i64) -> String {\n    caps_core::m::dup(crate::caps::installed(), x, &self.f, 7, \"a b\", 'c',)\n        .to_string_lossy()\n        .to_string()\n}\n",
        &native(&format!("{{\n        {INTERP_DELEGATES}\n    }}")),
    );
    fs::write(
        t.path().join("src/interpreter/builtins/m2.rs"),
        native("Ok(Value::str(effect_facts::m::dup(it.cap_grant(), crate::m::NAME).to_string()))"),
    )
    .unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(ok, "{out}");
    assert!(out.contains("0 counted, 1 delegating"), "{out}");
    // and the real shapes alone
    let Some((ok, out)) = run_planted(RT_DELEGATES, &native(INTERP_DELEGATES)) else { return };
    assert!(ok, "{out}");
    assert!(out.contains("0 counted, 1 delegating"), "{out}");
}

/// Plant 1: a method chain after the call that is not a listed representation conversion changes the meaning.
#[test]
fn plant_method_chain_after_the_shared_call_is_counted() {
    for body in [
        "Ok(Value::str(effect_facts::m::dup(it.cap_grant()).to_uppercase().trim_end()))",
        "Ok(Value::str(effect_facts::m::dup(it.cap_grant()).unwrap()))",
        "Ok(Value::str(effect_facts::m::dup(it.cap_grant()).to_string_lossy().to_string().to_lowercase()))",
    ] {
        assert_new(RT_DELEGATES, &native(body), body);
    }
    let rt = "pub fn dup() -> String {\n    crate::caps_core::m::dup(crate::caps::installed()).to_lowercase().trim().to_string()\n}\n";
    assert_new(rt, &native(INTERP_DELEGATES), "runtime chain");
}

/// Plant 2: operators, casts and calls to anything but a listed accessor inside the arguments are logic.
#[test]
fn plant_logic_in_the_shared_call_arguments_is_counted() {
    for body in [
        "Ok(Value::str(effect_facts::m::dup(it.cap_grant(), a + 1)))",
        "Ok(Value::str(effect_facts::m::dup(helper(a))))",
        "Ok(Value::str(effect_facts::m::dup((it.arg(&a, 0) * 2 + 7) % 13 - helper(x).wrapping_neg())))",
        "Ok(Value::str(effect_facts::m::dup(x as u8, !b)))",
        "Ok(Value::str(effect_facts::m::dup(it.cap_grant().unwrap())))",
        "Ok(Value::str(effect_facts::m::dup(-1)))",
    ] {
        assert_new(RT_DELEGATES, &native(body), body);
    }
    let rt = "pub fn dup(a: i64) -> String {\n    crate::caps_core::m::dup(a + 1).to_string()\n}\n";
    assert_new(rt, &native(INTERP_DELEGATES), "runtime argument arithmetic");
}

/// Plant 3: a second body for the key with logic (an interpreter registration in another file, or a smaller cfg'd
/// runtime variant that the largest-item pick would not see) makes the key counted.
#[test]
fn plant_a_second_body_with_logic_is_counted() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    plant_both(&t, RT_DELEGATES, &native(INTERP_DELEGATES));
    fs::write(
        t.path().join("src/interpreter/builtins/b.rs"),
        "pub fn register(r: &mut Registry) {\n    r.func(\"m::dup\", |_, a| {\n        let x = int(&a, 0)?;\n        let b = (x + 1) * 2;\n        Ok(Value::int(b - 2))\n    });\n}\n",
    )
    .unwrap();
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "second interpreter body: {out}");
    assert!(out.contains("NEW duplicate with logic: m::dup"), "{out}");
    assert!(out.contains("0 delegating"), "{out}");
    // runtime side: a smaller cfg'd variant with logic beside the delegating one
    let rt = format!("#[cfg(unix)]\n{RT_DELEGATES}#[cfg(windows)]\npub fn dup() -> String {{\n    x + 1\n}}\n");
    assert_new(&rt, &native(INTERP_DELEGATES), "second runtime body");
}

/// Plant 4: only the listed `Value` constructor wraps the call; any other `Value::<fn>(` can hold logic.
#[test]
fn plant_an_unlisted_value_wrapper_is_counted() {
    for body in [
        "Ok(Value::from_anything_with_logic(effect_facts::m::dup(it.cap_grant())))",
        "Ok(Value::int(effect_facts::m::dup(it.cap_grant())))",
        "Ok(Value::str(Value::str(effect_facts::m::dup(it.cap_grant()))))",
        "Some(Value::str(effect_facts::m::dup(it.cap_grant())))",
    ] {
        assert_new(RT_DELEGATES, &native(body), body);
    }
}

// ---- which modules are shared: the declarations decide, not the name ----

const RT_ROWS: &str = "pub fn dup(data: &str) -> Vec<String> {\n    crate::rows_core::dup(data)\n}\n";
/// The shapes of the csv natives: arguments converted by type, the result wrapped by type.
const INTERP_ROWS: &str = "Ok(core_value(rows_core::dup(&arg_str(&a, 0, \"dup\")?)))";

fn assert_delegates(rt: &str, interp: &str, what: &str) {
    let Some((ok, out)) = run_planted(rt, interp) else { return };
    assert!(ok, "{what}: {out}");
    assert!(out.contains("0 counted, 1 delegating"), "{what}: {out}");
}

/// A module that the compiler includes with `#[path]` from the runtime is shared, whatever it is called there and by any
/// path to it.
#[test]
fn a_module_both_sides_compile_from_one_file_is_shared() {
    for body in [
        INTERP_ROWS,
        "Ok(core_value(crate::interpreter::rows_core::dup(&core_arg::<Vec<String>>(it, &a, 0, \"dup\")?)))",
        "{\n        Ok(core_value(rows_core::dup(\n            &core_arg::<Vec<Vec<String>>>(it, &a, 0, \"dup\")?,\n            &core_arg(\n                it,\n                &a,\n                1,\n                \"dup\",\n            )?,\n        )))\n    }",
    ] {
        assert_delegates(RT_ROWS, &native(body), body);
    }
    let caps = "pub fn dup() -> i64 {\n    crate::caps_core::m::dup()\n}\n";
    assert_delegates(caps, &native("Ok(core_value(crate::ir::effect_facts::model::m::dup()))"), "by the module's own name");
}

/// A `_core` module that each side has for itself is two bodies: the runtime does not declare it, the compiler has a
/// module of its own, or its `#[path]` leads somewhere else.
#[test]
fn a_core_module_that_is_not_one_file_is_not_shared() {
    let Some(eco) = ecosystem() else { return };
    let run = |interpreter: &str, runtime: &str, module: &str| {
        let t = planted();
        plant_both(&t, &RT_ROWS.replace("rows_core", module), &native(&INTERP_ROWS.replace("rows_core", module)));
        fs::write(t.path().join("src/interpreter/mod.rs"), interpreter).unwrap();
        fs::write(t.path().join("crates/windjammer-runtime/src/lib.rs"), runtime).unwrap();
        let (b, p) = (ledger(t.path(), "baseline.txt", ""), ledger(t.path(), "prims.txt", ""));
        gate(&eco, t.path(), &b, &p)
    };
    let (ok, out) = run(INTERPRETER_MOD, "mod rows_core;\n", "rows_core");
    assert!(ok, "the shared module itself: {out}");
    let (ok, out) = run(&INTERPRETER_MOD.replace("rows_core/mod.rs", "rows_core.rs"), "mod rows_core;\n", "rows_core");
    assert!(ok, "the shared module as one file: {out}");
    let own = "mod own_core;\nmod builtins;\n";
    let elsewhere = "#[path = \"../shared/rows_core/mod.rs\"]\nmod rows_core;\n";
    let another_file = "#[path = \"../../crates/windjammer-runtime/src/rows_core/old.rs\"]\nmod rows_core;\n";
    let commented = "// #[path = \"../../crates/windjammer-runtime/src/rows_core/mod.rs\"]\nmod rows_core;\n";
    for (what, interpreter, runtime, module) in [
        ("each side has its own", own, "mod own_core;\n", "own_core"),
        ("a path to another directory", elsewhere, "mod rows_core;\n", "rows_core"),
        ("a path to another file", another_file, "mod rows_core;\n", "rows_core"),
        ("a path in a comment", commented, "mod rows_core;\n", "rows_core"),
        ("not declared by the runtime", INTERPRETER_MOD, "mod other;\n", "rows_core"),
    ] {
        let (ok, out) = run(interpreter, runtime, module);
        assert!(!ok && out.contains("NEW duplicate with logic: m::dup") && out.contains("0 delegating"), "{what}: {out}");
    }
}

/// Two different functions of one shared module are two meanings.
#[test]
fn calls_to_different_shared_functions_are_counted() {
    assert_new(RT_ROWS, &native(&INTERP_ROWS.replace("rows_core::dup", "rows_core::dup_trimmed")), "another function");
    assert_new(RT_ROWS, &native("Ok(core_value(effect_facts::m::dup(&arg_str(&a, 0, \"dup\")?)))"), "another module");
}

/// An argument is converted by the listed converters alone, and those take nothing but the native's own arguments.
#[test]
fn logic_in_a_converted_argument_is_counted() {
    for arg in [
        "arg_str(&a, 0, \"dup\")?.trim()",
        "arg_str(&a, first(it), \"dup\")?",
        "arg_str(&b, 0, \"dup\")?",
        "arg_str(&a, 0, \"dup\").unwrap_or_default()",
        "rows_without_blanks(it, &a, 0, \"dup\")?",
        "core_arg::<{ N + 1 }>(it, &a, 0, \"dup\")?",
    ] {
        assert_new(RT_ROWS, &native(&format!("Ok(core_value(rows_core::dup(&{arg})))")), arg);
    }
    assert_new(RT_ROWS, &native("Ok(sorted_value(rows_core::dup(&arg_str(&a, 0, \"dup\")?)))"), "an unlisted result wrapper");
}

/// The primitives ledger is for bodies that are host primitives; a pair with one shared body does not belong there.
#[test]
fn a_primitives_entry_for_a_shared_body_fails() {
    let Some(eco) = ecosystem() else { return };
    let t = planted();
    plant_both(&t, RT_ROWS, &native(INTERP_ROWS));
    let b = ledger(t.path(), "baseline.txt", "");
    let p = ledger(t.path(), "prims.txt", "m::dup | no second body\n");
    let (ok, out) = gate(&eco, t.path(), &b, &p);
    assert!(!ok, "{out}");
    assert!(out.contains("primitives entry not needed: both bodies of m::dup only call rows_core::dup"), "{out}");
}

/// Each engine's own random generator, passed to the shared body, still delegates; a value drawn on the way does not.
#[test]
fn a_shared_call_given_each_engines_generator_delegates() {
    let runtime = |rng: &str| format!("pub fn dup(n: usize) -> String {{\n    crate::rows_core::dup(n, {rng})\n}}\n");
    let interp = |rng: &str| native(&format!("Ok(core_value(rows_core::dup(core_arg::<usize>(it, &a, 0, \"dup\")?, {rng})))"));
    assert_delegates(&runtime("rand::thread_rng()"), &interp("it.rng()"), "each engine's generator");
    assert_new(&runtime("rand::thread_rng()"), &interp("it.rng().gen()"), "a value drawn in the interpreter");
    assert_new(&runtime("rand::thread_rng().gen()"), &interp("it.rng()"), "a value drawn in the runtime");
}
