//! Ratchet: tests start cargo and rustc through the parallelism cap (tests/common/capped.rs), not bare.
//!
//! A raw spawn of `cargo`, `rustc` or the `CARGO` the test run was started with gives its child every core, whatever
//! `RUST_TEST_THREADS` says. A spawn counts as capped when `capped(` appears on its statement (the same line, the two
//! lines before, or the dozen after). Every other spawn is counted per file and compared with
//! `tests/common/raw_spawn_ledger.tsv` (`path<TAB>count`): a count may only fall, and a file that is not in the
//! ledger has none. When you remove or cap a spawn, lower its row.

use std::path::{Path, PathBuf};

const LEDGER: &str = "tests/common/raw_spawn_ledger.tsv";

/// The spellings of a raw spawn (built here so this file does not spell them itself).
fn spellings() -> [String; 3] {
    [["Command::new(\"", "cargo\")"].concat(), ["Command::new(\"", "rustc\")"].concat(), ["env!(\"", "CARGO\")"].concat()]
}

/// Lines of `src` (1-based) with a raw, uncapped spawn outside a `//` comment.
fn raw_spawns(src: &str) -> Vec<(usize, String)> {
    let words = spellings();
    let lines: Vec<&str> = src.lines().collect();
    let code = |l: &str| l.split("//").next().unwrap_or_default().to_string();
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let c = code(l);
        if !words.iter().any(|w| c.contains(w.as_str())) {
            continue;
        }
        let lo = i.saturating_sub(2);
        let hi = (i + 13).min(lines.len());
        if lines[lo..hi].iter().any(|n| code(n).contains("capped(")) {
            continue;
        }
        out.push((i + 1, l.trim().to_string()));
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for p in rd.flatten().map(|e| e.path()) {
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

fn ledger(text: &str) -> std::collections::BTreeMap<String, usize> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (path, n) = l.split_once('\t').unwrap_or_else(|| panic!("bad ledger row `{l}`"));
            (path.to_string(), n.trim().parse().unwrap_or_else(|_| panic!("bad count in ledger row `{l}`")))
        })
        .collect()
}

/// Measured counts per file, as relative paths, for the sources under `tests/`.
fn measure(root: &Path) -> std::collections::BTreeMap<String, Vec<(usize, String)>> {
    let mut files = Vec::new();
    rust_files(&root.join("tests"), &mut files);
    files.sort();
    assert!(files.len() > 500, "too few test sources found: {}", files.len());
    let mut by_file = std::collections::BTreeMap::new();
    for f in &files {
        let rel = f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let found = raw_spawns(&std::fs::read_to_string(f).unwrap_or_default());
        if !found.is_empty() {
            by_file.insert(rel, found);
        }
    }
    by_file
}

/// Per-file violations of `ledger` by `measured`: more spawns than the row allows, or a file with no row.
fn over_ledger(measured: &std::collections::BTreeMap<String, Vec<(usize, String)>>, ledger: &std::collections::BTreeMap<String, usize>) -> Vec<String> {
    let mut problems = Vec::new();
    for (file, found) in measured {
        let allowed = ledger.get(file).copied().unwrap_or(0);
        if found.len() > allowed {
            let sites: Vec<String> = found.iter().map(|(n, l)| format!("  {file}:{n}: {l}")).collect();
            problems.push(format!("{file}: {} raw spawns, ledger allows {allowed}\n{}", found.len(), sites.join("\n")));
        }
    }
    problems
}

#[test]
fn raw_cargo_and_rustc_spawns_do_not_grow() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let measured = measure(root);
    let text = std::fs::read_to_string(root.join(LEDGER)).unwrap_or_else(|e| panic!("{LEDGER} is missing: {e}"));
    let ledger = ledger(&text);
    let problems = over_ledger(&measured, &ledger);
    assert!(
        problems.is_empty(),
        "a test starts cargo or rustc without a parallelism cap. Wrap the command: `capped::capped(&mut cmd)` \
         (`#[path = \"common/capped.rs\"] mod capped;`), instead of raising {LEDGER}:\n{}",
        problems.join("\n")
    );
    let stale: Vec<String> = ledger
        .iter()
        .filter(|(f, n)| measured.get(*f).map_or(0, Vec::len) < **n)
        .map(|(f, n)| format!("{f}: ledger {n}, measured {}", measured.get(f).map_or(0, Vec::len)))
        .collect();
    if !stale.is_empty() {
        eprintln!("NOTE: can tighten {LEDGER}:\n{}", stale.join("\n"));
    }
}

/// Mutation self-test of the scan: a raw spawn is found in each spelling, a capped one and a comment are not.
#[test]
fn the_scan_finds_a_raw_spawn() {
    for w in spellings() {
        let raw = format!("fn f() {{\n    let c = {w};\n}}\n");
        assert_eq!(raw_spawns(&raw).len(), 1, "{w}");
    }
    let [cargo, ..] = spellings();
    let capped = format!("fn f() {{\n    let mut c = {cargo};\n    c.arg(\"build\");\n    capped::capped(&mut c);\n}}\n");
    assert!(raw_spawns(&capped).is_empty());
    assert!(raw_spawns(&format!("// {cargo}\n")).is_empty());
}

/// The gate fails when a file grows a raw spawn the ledger does not know.
#[test]
fn a_new_raw_spawn_exceeds_the_ledger() {
    let [cargo, ..] = spellings();
    let mut measured = std::collections::BTreeMap::new();
    measured.insert("tests/new_test.rs".to_string(), raw_spawns(&format!("fn f() {{ let c = {cargo}; }}\n")));
    assert_eq!(over_ledger(&measured, &ledger("")).len(), 1);
    assert_eq!(over_ledger(&measured, &ledger("tests/new_test.rs\t1\n")).len(), 0);
}
