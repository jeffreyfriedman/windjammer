//! f32 bit-exactness: every program of `tests/f32_parity` prints f32 results as `to_bits()` hex and f64 widenings
//! as `{:016x}`; the tree walker, the resolved engine, the resolved engine with every loop eager in machine code
//! (`WJ_JIT_LOOP_HOT=0`) and the COMPILED Rust program (`wj build --no-cargo` + rustc) must print the same bytes
//! (ADR-0030: an agent comparing `wj run` and `wj run --compiled` sees the same bits). Programs use only
//! operations whose f32 result Rust defines exactly (no libm function: those are ledger rows L1/L2). The
//! `dot_product_*` programs hold the f32 and f64 dot products, whose sums keep the source order (ADR-0052).
//! Soundness: `docs/design/interp-f32-units.md`.
//!
//! The `f32_jit_*` programs are pure f32 scalar code (locals, parameters, literals, arithmetic, comparisons, casts and
//! the exact methods): machine code must take every loop and function body of them
//! (`docs/design/interp-soundness/f32-scalars.md`), so the eager run above really is the machine code's answer.
//! `f32_jit_containers.wj` adds f32 stores into and loads from vectors, struct fields and maps
//! (`docs/design/interp-soundness/f32-rows.md`).

#[path = "common/mutant.rs"]
mod mutant;
#[path = "common/scratch.rs"]
mod scratch;
use mutant::Arm;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn programs() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/f32_parity");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wj")).collect();
    v.sort();
    v
}

fn interpreted(p: &Path, engine: &str, loop_hot: Option<&str>) -> String {
    let mut c = Command::new(WJ);
    c.env_remove("WJ_JIT_LOOP_HOT");
    if let Some(h) = loop_hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{} ({engine}): {}{}", p.display(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into()
}

fn compiled(p: &Path) -> String {
    let scratch = Scratch::new("f32bits");
    let out = scratch.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let b = Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(&out).arg(p).output().unwrap();
    assert!(b.status.success(), "wj build {}: {}", p.display(), String::from_utf8_lossy(&b.stderr));
    let rs = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "rs")).expect("no .rs emitted");
    let bin = scratch.join("prog");
    let r = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
    assert!(r.status.success(), "rustc rejected {}: {}", p.display(), String::from_utf8_lossy(&r.stderr));
    let run = Command::new(&bin).output().unwrap();
    String::from_utf8_lossy(&run.stdout).into()
}

#[test]
fn f32_programs_print_the_same_bits_in_every_engine_and_compiled_rust() {
    let progs = programs();
    assert!(!progs.is_empty());
    for p in progs {
        let walker = interpreted(&p, "walker", None);
        let resolved = interpreted(&p, "resolved", None);
        let eager = interpreted(&p, "resolved", Some("0"));
        let rust = compiled(&p);
        assert!(!walker.is_empty(), "{} printed nothing", p.display());
        assert_eq!(walker, rust, "{}: walker differs from compiled Rust", p.display());
        assert_eq!(resolved, rust, "{}: resolved engine differs from compiled Rust", p.display());
        assert_eq!(eager, rust, "{}: eager machine-code loops differ from compiled Rust", p.display());
    }
}

/// Float dot products sum in source order in every engine and in compiled Rust (ADR-0052: no reassociation).
/// `dot_product_{f32,f64}.wj` print, per row, the bits of a `for` loop's `s += a[i] * b[i]` and of the same sum as a
/// `while` loop. The compiled program's two columns agree, the walker and the resolved engine print the compiled
/// bytes, and the empty sum is the accumulator's -0.0. Lengths 0, 3, 4, 5, 8 and 17 with mixed magnitudes, -0.0
/// products and NaNs: a sum split over 4 or 8 lanes prints other bits (mutant: restore the multi-accumulator
/// dot-product emission in `codegen/rust/simd_transform.rs`).
fn dot_product_sums_in_source_order(file: &str, neg_zero: &str) {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/f32_parity").join(file);
    let rust = compiled(&p);
    let mut bad = Vec::new();
    let rows: Vec<Vec<&str>> = rust.lines().map(|l| l.split_whitespace().collect()).collect();
    if rows.len() < 14 {
        bad.push(format!("expected at least 14 rows, compiled Rust printed:\n{rust}"));
    }
    for r in &rows {
        if r.len() != 3 || r[1] != r[2] {
            bad.push(format!("compiled `for` sum differs from the source-order sum: {}", r.join(" ")));
        }
        if r.first() == Some(&"empty") && r.get(1) != Some(&neg_zero) {
            bad.push(format!("the empty sum is not -0.0 ({neg_zero}): {}", r.join(" ")));
        }
    }
    for (engine, out) in [("walker", interpreted(&p, "walker", None)), ("resolved", interpreted(&p, "resolved", None))] {
        for (i, c) in out.lines().zip(rust.lines()) {
            if i != c {
                bad.push(format!("{engine} `{i}` vs compiled `{c}`"));
            }
        }
        if out.lines().count() != rust.lines().count() {
            bad.push(format!("{engine} printed {} rows, compiled Rust {}", out.lines().count(), rust.lines().count()));
        }
    }
    assert!(bad.is_empty(), "{file}:\n{}", bad.join("\n"));
}

#[test]
fn f32_dot_products_sum_in_source_order() {
    dot_product_sums_in_source_order("dot_product_f32.wj", "80000000");
}

#[test]
fn f64_dot_products_sum_in_source_order() {
    dot_product_sums_in_source_order("dot_product_f64.wj", "8000000000000000");
}

/// stderr of the eager machine-code run with `WJ_JIT_DEBUG`: the `[jit]` verdicts and the counter lines.
fn eager_report(p: &Path, arm: Arm) -> (String, String) {
    let mut c = Command::new(WJ);
    arm.apply(c.env_remove("WJ_JIT").env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "0"));
    let o = c.args(["run", "--interpret", "--no-lint", "--engine", "resolved"]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

fn counter(report: &str, line: &str, name: &str) -> u64 {
    let l = report.lines().find_map(|l| l.strip_prefix(line)).unwrap_or_else(|| panic!("no `{line}` line in:\n{report}"));
    let words: Vec<&str> = l.split_whitespace().collect();
    words.chunks(2).find(|w| w[0] == name).and_then(|w| w.get(1)?.parse().ok()).unwrap_or_else(|| panic!("no `{name}` in `{l}`"))
}

/// The f32 scalar programs run in machine code: no loop or function body of them is refused, and f32 units are
/// compiled. Before f32 was a unit scalar every loop of these programs was `outside the subset`.
#[test]
fn f32_scalar_programs_are_not_refused_by_machine_code() {
    let progs: Vec<PathBuf> = programs().into_iter().filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("f32_jit_")).collect();
    assert!(progs.len() >= 4, "the f32_jit_* programs are missing");
    for p in progs {
        let (_, report) = eager_report(&p, Arm::NONE);
        let refused: Vec<&str> = report.lines().filter(|l| l.contains("outside the subset")).collect();
        assert!(refused.is_empty(), "{}: machine code refused\n{}", p.display(), refused.join("\n"));
        assert_eq!(counter(&report, "[fallback] ", "jitrefused"), 0, "{}: {report}", p.display());
        assert!(counter(&report, "[fast] ", "f32units") > 0, "{}: no f32 unit was compiled\n{report}", p.display());
    }
}

/// f32 fields of a `Vec` of structs are read and written in place through row views
/// (`docs/design/interp-soundness/f32-rows.md`): the pair loops of `f32_row_views.wj` hoist their views, and the only
/// loops machine code declines are the drivers whose other statement is a call or a struct push. Before row views took
/// f32 fields every such access was a helper call and no loop of the program could hoist a view.
#[test]
fn f32_struct_fields_are_read_and_written_through_row_views() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/f32_parity/f32_row_views.wj");
    let (_, report) = eager_report(&p, Arm::NONE);
    assert!(counter(&report, "[fast] ", "f32units") > 0, "no f32 unit was compiled\n{report}");
    assert!(counter(&report, "[fast] ", "hoisted") > 0, "no loop hoisted an f32 row view\n{report}");
    assert!(counter(&report, "[fast] ", "rowview") > 0, "f32 fields were not reached through row views\n{report}");
    for l in report.lines().filter(|l| l.contains("outside the subset")) {
        assert!(l.ends_with("1 of its 2 statements run in the closures"), "machine code refused more than a driver loop: {l}");
    }
}

/// Fields of a struct nested in the elements (`v[i].pos.x`) are read and written in place through nested row views
/// (`docs/design/interp-soundness/nested-rows.md`): machine code takes every loop of `f32_nested_rows.wj` marked
/// `in place`, builds views with nested paths and hoists them. Before nested row views every such loop was
/// `outside the subset` (no nested form of a store target, no scalar type for a struct-typed field).
#[test]
fn nested_struct_fields_are_read_and_written_through_row_views() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/f32_parity/f32_nested_rows.wj");
    let (_, report) = eager_report(&p, Arm::NONE);
    let src = std::fs::read_to_string(&p).unwrap();
    let marked: Vec<usize> = src.lines().enumerate().filter(|(_, l)| l.ends_with("// in place")).map(|(i, _)| i + 1).collect();
    assert!(marked.len() >= 6, "the `in place` loops are missing");
    // every `[jit]` verdict of the file: (line, compiled). A marked loop has its own verdict, or is part of the unit
    // (a whole function body, an enclosing loop) whose verdict is the nearest one above it
    let verdicts: Vec<(usize, bool)> = report
        .lines()
        .filter(|l| l.starts_with("[jit] "))
        .filter_map(|l| {
            let rest = l.split("f32_nested_rows.wj:").nth(1)?;
            let (n, what) = rest.split_once(": ")?;
            Some((n.parse().ok()?, what == "compiled"))
        })
        .collect();
    for line in marked {
        let unit = verdicts.iter().filter(|(n, _)| *n <= line).max_by_key(|(n, _)| *n);
        assert!(matches!(unit, Some((_, true))), "the loop at line {line} is not machine code\n{report}");
    }
    assert!(counter(&report, "[fast] ", "nestview") > 0, "no row view with a nested path was built\n{report}");
    assert!(counter(&report, "[fast] ", "hoisted") > 0, "no loop hoisted a nested row view\n{report}");
    assert!(counter(&report, "[fast] ", "rowview") > 0, "nested fields were not reached through row views\n{report}");
}

/// Counter `name` of the `[fast]` or `[fallback]` line of `report`, 0 when absent.
fn count(report: &str, name: &str) -> u64 {
    let lines = report.lines().filter_map(|l| l.strip_prefix("[fast] ").or_else(|| l.strip_prefix("[fallback] ")));
    let words: Vec<&str> = lines.flat_map(|l| l.split_whitespace()).collect();
    words.chunks(2).find(|w| w[0] == name).and_then(|w| w.get(1)?.parse().ok()).unwrap_or(0)
}

/// Mutation gate (debug builds): each rounding rule of the f32 lowering left out changes the bits some program prints
/// (`docs/design/interp-soundness/f32-scalars.md`). Each is judged on a run without it that prints the walker's
/// output and takes the counted paths where the mutated code lives (`mutant::killed`).
#[test]
#[cfg(debug_assertions)]
fn every_f32_rounding_rule_is_load_bearing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (m, program, paths) in F32_MUTANTS {
        let p = root.join(program);
        let walker = interpreted(&p, "walker", None);
        let what = format!("eager machine code prints the walker's output and takes {paths:?}");
        let reach = |o: &(String, String)| o.0 == walker && !walker.is_empty() && paths.iter().all(|n| count(&o.1, n) > 0);
        mutant::killed(program, m, &|a| eager_report(&p, a), (&what, &reach), &|_, m| m.0 != walker).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Each f32 mutant of `src/interpreter/resolved/jit` with a program whose output it changes, and the counters
/// (`[fast]`, `[fallback]`) that show the program reaches the mutated code without it.
#[cfg(debug_assertions)]
const F32_MUTANTS: &[(&str, &str, &[&str])] = &[
    ("f32noround", "tests/f32_parity/f32_jit_casts.wj", &["f32units"]),
    ("f32endround", "tests/f32_parity/f32_jit_scalar_loops.wj", &["f32units"]),
    ("f32litcmp", "tests/engine_parity/jit_f32_open_literals.wj", &["f32units"]),
    ("f32nearest", "tests/f32_parity/f32_jit_fn_units.wj", &["f32units", "fnunit"]),
    ("f32operand", "tests/engine_parity/jit_f32_open_literals.wj", &["f32units"]),
    ("f32nofold", "tests/f32_parity/f32_jit_scalar_loops.wj", &["f32units"]),
    ("f32cast", "tests/f32_parity/f32_jit_casts.wj", &["f32units"]),
    // row views of f32 fields (`rows.rs`, `lower_rows.rs`): the cell's width, the rounding of a stored literal, the
    // unique-owner precondition of a view, and its clearing by a closure-run statement
    ("f32rowwidth", "tests/f32_parity/f32_row_views.wj", &["rowview", "hoisted"]),
    ("f32rowlit", "tests/engine_parity/jit_f32_row_open_literals.wj", &["rowview", "f32units"]),
    ("rowshared", "tests/f32_parity/f32_row_views.wj", &["rowview", "hoisted"]),
    ("rowstale", "tests/f32_parity/f32_row_views.wj", &["rowview"]),
    // nested row views (`docs/design/interp-soundness/nested-rows.md`): the nested field's place in the view, the
    // unique-owner precondition of a nested struct (in the view and in the helper's store), the clearing of the view
    // when a nested struct is copied out or replaced, and the rounding of a literal stored into a nested f32 cell
    ("nestpath", "tests/f32_parity/f32_nested_rows.wj", &["nestview"]),
    ("nestshare", "tests/f32_parity/f32_nested_rows.wj", &["nestview"]),
    ("nestwrite", "tests/f32_parity/f32_nested_rows.wj", &["nestview"]),
    ("rowstale", "tests/f32_parity/f32_nested_rows.wj", &["rowview"]),
    ("f32rowlit", "tests/engine_parity/jit_nested_row_open_literals.wj", &["rowview", "nestview"]),
    // `for` loops over a vector of structs (`resolved/forloop.rs`, docs/design/interp-soundness/for-in-struct.md): the
    // store of the loop variable into its element when its turn ends, the element read when its turn comes (not when
    // the loop starts), the length read once, a reference iterated by reference, and a held vector iterated as it was
    ("wbskip", "tests/f32_parity/forin_struct.wj", &["forwb"]),
    // (forin_struct.wj takes the reference path too, but no loop there changes what the reference reaches mid-loop)
    ("forrefsnap", "tests/engine_parity/forin_struct_alias.wj", &["forref"]),
    ("forsnapref", "tests/engine_parity/forin_struct_alias.wj", &["forref"]),
    // loads of f32 cells marked known rounded (`docs/design/interp-soundness/f32-cell-rounded.md`): a view over an
    // unrounded cell, the helper's value trusted, an unrounded value stored through a view, an f64 cell marked too
    ("f32cellfill", "tests/engine_parity/jit_f32_cell_unrounded.wj", &["f32cellround", "rowview"]),
    ("f32cellslow", "tests/engine_parity/jit_f32_cell_unrounded.wj", &["f32cellround", "rowview"]),
    ("f32cellstore", "tests/engine_parity/jit_f32_cell_unrounded.wj", &["f32cellround", "rowview"]),
    ("f32cellf64", "tests/engine_parity/jit_f32_cell_unrounded.wj", &["f32cellround", "rowview"]),
    // the same requirement in the view of a shape with nested structs (`fill_nested`): an element's own unrounded cell
    ("nestcellfill", "tests/engine_parity/jit_f32_cell_nested_unrounded.wj", &["nestview", "f32cellround"]),
    // a compound `let` declares a slot for a value-pattern name (`docs/design/interp-soundness/declared-type-guards.md`)
    ("letvalpat", "tests/engine_parity/let_value_pattern_shadow.wj", &[]),
    // a reference reaching an unboxed parameter deopts the call to the walker (guard 3)
    ("refparamdeopt", "tests/engine_parity/param_ref_deopt.wj", &["deopt"]),
];

/// Loads of f32 cells are used as f32 operands without a second rounding
/// (`docs/design/interp-soundness/f32-cell-rounded.md`): units of `f32_cell_rounded.wj` are compiled with such loads,
/// through hoisted views. `jit_f32_cell_unrounded.wj` holds an f32-tagged value that is not an f32 in a cell: the
/// engines agree on it (the engine-parity corpus), and no view may make its loops silent about it.
#[test]
fn f32_cell_loads_are_known_rounded_operands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let p = root.join("tests/f32_parity/f32_cell_rounded.wj");
    let (_, report) = eager_report(&p, Arm::NONE);
    assert!(counter(&report, "[fast] ", "f32cellround") > 0, "no unit used an f32 cell as a known rounded operand\n{report}");
    assert!(counter(&report, "[fast] ", "hoisted") > 0, "no loop hoisted an f32 row view\n{report}");
    let p = root.join("tests/engine_parity/jit_f32_cell_unrounded.wj");
    let walker = interpreted(&p, "walker", None);
    let (eager, report) = eager_report(&p, Arm::NONE);
    assert_eq!(eager, walker, "an unrounded f32 cell reached a load that trusts it\n{report}");
    assert_eq!(interpreted(&p, "resolved", None), walker);
    assert!(counter(&report, "[fast] ", "f32cellround") > 0, "the program's loops were not compiled with trusted loads\n{report}");
}
