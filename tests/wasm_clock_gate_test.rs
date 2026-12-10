#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! The browser playground (ADR-0034) runs this library compiled to wasm32-unknown-unknown, where
//! `Instant::now()` and `SystemTime::now()` panic ("time not implemented on this platform"). A clock read that
//! the interpreter or the checker reaches on that target breaks every playground run, and nothing but a wasm
//! build shows it. This gate makes each clock read in `src/` a decision: `tests/wasm_clock_sites.txt` lists, per
//! file, how many ungated reads it has (`FILE COUNT`), and the test fails when a file gains one, gains a first
//! one, or loses one without the list being lowered. A read is not counted when `cfg(not(target_arch =
//! "wasm32"))` (or `cfg!(...)`) appears on the same line or one of the two lines before it. A read is also not
//! counted when its file belongs to a module that is gated off for wasm: the gate walks the module tree from
//! `src/lib.rs`, `src/main.rs` and `src/bin/*.rs`, following each `mod x;` item to `x.rs`, `x/mod.rs` or its
//! `#[path]`, and a `mod x;` preceded (same line or the two lines above) by `#[cfg(not(target_arch =
//! "wasm32"))]` gates the file and, transitively, every module declared below it. A positive
//! `cfg(target_arch = "wasm32")` does not gate a module, and a file reached by both a gated and an ungated
//! declaration stays counted. Modules are resolved from declarations, never from file or directory names.
//!
//! A new read belongs behind a clock port (`interpreter::engine::Epoch`, the simulated world's clock), behind
//! that cfg, or in a module only the native CLI reaches; only then may the count in the list be raised. The
//! end-to-end check is `scripts/book/playground_check.wj` (the `Playground parity` step of book.yml).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn ungated_reads(text: &str) -> usize {
    let lines: Vec<&str> = text.lines().collect();
    let gated = |l: &str| l.contains("target_arch") && l.contains("wasm32");
    (0..lines.len())
        .filter(|&i| {
            let l = lines[i].trim_start();
            let code = !l.starts_with("//");
            code && (l.contains("Instant::now(") || l.contains("SystemTime::now("))
                && !(i.saturating_sub(2)..=i).any(|j| gated(lines[j]))
        })
        .count()
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// The `mod x;` items of a file as `(name, #[path] value, gated off for wasm)`.
fn mod_items(text: &str) -> Vec<(String, Option<String>, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let squash = |l: &str| l.split_whitespace().collect::<String>();
    let mut items = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let mut l = raw.trim();
        if let Some(r) = l.strip_prefix("pub") {
            l = r.trim_start();
            if l.starts_with('(') {
                l = l.split_once(')').map_or("", |(_, r)| r.trim_start());
            }
        }
        let Some(rest) = l.strip_prefix("mod ") else { continue };
        let Some(name) = rest.trim().strip_suffix(';') else { continue };
        let above = &lines[i.saturating_sub(2)..i];
        let gated = above.iter().any(|a| squash(a).contains("cfg(not(target_arch=\"wasm32\"))"));
        let path = above.iter().find_map(|a| {
            let a = a.trim();
            let v = a.strip_prefix("#[path")?.trim_start().strip_prefix('=')?.trim_start();
            Some(v.split('"').nth(1)?.to_string())
        });
        items.push((name.trim().to_string(), path, gated));
    }
    items
}

/// Files in the module tree below `src` that are gated off for wasm, found by following `mod` items from the
/// crate roots.
fn module_gated_files(src: &Path) -> BTreeSet<PathBuf> {
    let mut roots: Vec<PathBuf> = ["lib.rs", "main.rs"].iter().map(|f| src.join(f)).filter(|p| p.is_file()).collect();
    if let Ok(rd) = fs::read_dir(src.join("bin")) {
        let mut bins: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect();
        bins.sort();
        roots.extend(bins);
    }
    // (file, directory its child modules live in, gated)
    let mut todo: Vec<(PathBuf, PathBuf, bool)> =
        roots.into_iter().map(|r| (normalize(&r), normalize(r.parent().unwrap()), false)).collect();
    let (mut seen, mut gated, mut open) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    while let Some((file, dir, g)) = todo.pop() {
        if !seen.insert((file.clone(), g)) {
            continue;
        }
        (if g { &mut gated } else { &mut open }).insert(file.clone());
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let file_dir = file.parent().unwrap().to_path_buf();
        for (name, path, decl_gated) in mod_items(&text) {
            let candidates = match &path {
                Some(p) => vec![file_dir.join(p)],
                None => vec![dir.join(format!("{name}.rs")), dir.join(&name).join("mod.rs")],
            };
            let Some(child) = candidates.into_iter().map(|c| normalize(&c)).find(|c| c.is_file()) else { continue };
            let is_mod_rs = child.file_name().is_some_and(|f| f == "mod.rs") || path.is_some(); // a #[path] file owns its directory like mod.rs
            let child_dir = if is_mod_rs { child.parent().unwrap().to_path_buf() } else { child.with_extension("") };
            todo.push((child, child_dir, g || decl_gated));
        }
    }
    gated.difference(&open).cloned().collect()
}

/// Ungated clock reads per file (relative to `base`) for every `.rs` file below `src`.
fn counted_in(base: &Path, src: &Path) -> BTreeMap<String, usize> {
    let mut files = Vec::new();
    rust_files(src, &mut files);
    let skip = module_gated_files(src);
    files
        .iter()
        .filter(|p| !skip.contains(&normalize(p)))
        .filter_map(|p| {
            let n = ungated_reads(&fs::read_to_string(p).ok()?);
            (n > 0).then(|| (p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), n))
        })
        .collect()
}

fn measured() -> BTreeMap<String, usize> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    counted_in(root, &root.join("src"))
}

fn recorded() -> BTreeMap<String, usize> {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasm_clock_sites.txt")).unwrap();
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (f, n) = l.split_once(' ').unwrap();
            (f.to_string(), n.trim().parse().unwrap())
        })
        .collect()
}

#[test]
fn clock_reads_in_src_match_the_recorded_list() {
    let (now, then) = (measured(), recorded());
    let mut problems = Vec::new();
    for (f, n) in &now {
        match then.get(f) {
            None => problems.push(format!("{f}: {n} new clock read(s); wasm32 panics on them (see the module docs)")),
            Some(m) if n > m => problems.push(format!("{f}: {n} clock reads, {m} recorded; gate the new one or use a clock port")),
            Some(m) if n < m => problems.push(format!("{f}: {n} clock reads, {m} recorded; lower the count in tests/wasm_clock_sites.txt")),
            _ => {}
        }
    }
    for f in then.keys().filter(|f| !now.contains_key(*f)) {
        problems.push(format!("{f}: no clock reads any more; delete its line from tests/wasm_clock_sites.txt"));
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn a_read_behind_the_wasm_cfg_is_not_counted_and_a_bare_one_is() {
    assert_eq!(ungated_reads("fn f() { let t = std::time::Instant::now(); }"), 1);
    assert_eq!(ungated_reads("#[cfg(not(target_arch = \"wasm32\"))]\nlet t = SystemTime::now();"), 0);
    assert_eq!(ungated_reads("// Instant::now() in a comment"), 0);
}

fn tree(tag: &str, files: &[(&str, &str)]) -> (PathBuf, BTreeMap<String, usize>) {
    let base = std::env::temp_dir().join(format!("wasm_clock_gate_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    for (f, text) in files {
        let p = base.join("src").join(f);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let counted = counted_in(&base, &base.join("src"));
    let _ = fs::remove_dir_all(&base);
    (base, counted)
}

const READ: &str = "fn f() { let t = std::time::Instant::now(); }\n";
const NOT_WASM: &str = "#[cfg(not(target_arch = \"wasm32\"))]\n";

#[test]
fn a_read_in_a_module_gated_off_for_wasm_is_not_counted() {
    let lib = format!("{NOT_WASM}mod native;\nmod other;\n");
    let (_, c) = tree("gated", &[("lib.rs", &lib), ("native.rs", READ), ("other.rs", "")]);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn a_read_in_a_submodule_of_a_gated_module_is_not_counted() {
    let lib = format!("{NOT_WASM}pub mod native;\n");
    let (_, c) = tree(
        "sub",
        &[("lib.rs", &lib), ("native/mod.rs", "mod deep;\nmod flat;\n"), ("native/deep.rs", READ), ("native/flat/mod.rs", "mod leaf;\n"), ("native/flat/leaf.rs", READ)],
    );
    assert!(c.is_empty(), "{c:?}");
    let lib = format!("{NOT_WASM}mod parent;\n");
    let (_, c) = tree("sub2", &[("lib.rs", &lib), ("parent.rs", "mod child;\n"), ("parent/child.rs", READ)]);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn a_read_in_a_module_that_is_not_gated_is_counted() {
    let (_, c) = tree("open", &[("lib.rs", "mod live;\n"), ("live.rs", "mod inner;\n"), ("live/inner.rs", READ)]);
    assert_eq!(c.get("src/live/inner.rs"), Some(&1), "{c:?}");
    // the cfg must sit within two lines of the mod item, and a gated sibling does not gate this one
    let lib = format!("{NOT_WASM}mod native;\n\n\n\nmod live;\n");
    let (_, c) = tree("far", &[("lib.rs", &lib), ("native.rs", READ), ("live.rs", READ)]);
    assert_eq!(c.keys().collect::<Vec<_>>(), ["src/live.rs"], "{c:?}");
}

#[test]
fn a_positive_wasm_cfg_on_a_module_does_not_gate_it() {
    let (_, c) = tree("positive", &[("lib.rs", "#[cfg(target_arch = \"wasm32\")]\nmod web;\n"), ("web.rs", READ)]);
    assert_eq!(c.get("src/web.rs"), Some(&1), "{c:?}");
}
