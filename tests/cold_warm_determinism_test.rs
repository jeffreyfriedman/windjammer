#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

//! A build must not depend on what an earlier build left behind. A file's own previous `.wj.meta`
//! sidecar is an output, never an input: cold (no `.wj-cache`) and warm (cache from the previous
//! build) builds of the same source must emit byte-identical Rust. Regression: `trait_basics.wj`
//! emitted `d.speak("Rex")` warm and `d.speak("Rex".to_string())` cold.

use std::path::{Path, PathBuf};
use std::process::Command;

fn corpus_all() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/verified");
    let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "wj"))
        .collect();
    all.sort();
    all
}

fn corpus_sample() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/verified");
    let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "wj"))
        .collect();
    all.sort();
    let must = ["trait_basics.wj", "generics_struct.wj"];
    let mut out: Vec<PathBuf> = all
        .iter()
        .filter(|p| must.iter().any(|m| p.file_name().is_some_and(|n| n == *m)))
        .cloned()
        .collect();
    // A stable sample: every 12th program.
    out.extend(all.iter().step_by(12).cloned());
    out.sort();
    out.dedup();
    out
}

fn build(project: &Path, src: &Path, out: &Path) -> Option<String> {
    let _ = std::fs::remove_dir_all(out);
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .current_dir(project)
        .arg("build")
        .arg(src)
        .arg("-o")
        .arg(out)
        .arg("--no-cargo")
        .output()
        .unwrap();
    if !o.status.success() {
        return None;
    }
    let stem = src.file_stem().unwrap().to_string_lossy().to_string();
    std::fs::read_to_string(out.join(format!("{stem}.rs"))).ok()
}

fn assert_cold_equals_warm(files: Vec<PathBuf>) {
    let mut diverged = Vec::new();
    for file in files {
        let project = tempfile::TempDir::new().unwrap();
        std::fs::write(project.path().join("wj.toml"), "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2025\"\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        let local = project.path().join("src").join(file.file_name().unwrap());
        std::fs::copy(&file, &local).unwrap();
        let out = project.path().join("out");
        let cold = build(project.path(), &local, &out);
        let warm1 = build(project.path(), &local, &out);
        let warm2 = build(project.path(), &local, &out);
        if cold != warm1 || warm1 != warm2 {
            diverged.push(file.file_name().unwrap().to_string_lossy().to_string());
        }
    }
    assert!(diverged.is_empty(), "cold/warm builds differ for: {diverged:?}");
}

/// Per-commit gate: a stable sample of the golden corpus.
#[test]
fn cold_and_warm_builds_emit_identical_rust() {
    assert_cold_equals_warm(corpus_sample());
}

/// Nightly / CI gate: the whole golden corpus (`cargo test -- --ignored cold_and_warm_whole_corpus`).
#[test]
#[ignore = "whole-corpus run; nightly/CI"]
fn cold_and_warm_whole_corpus_emit_identical_rust() {
    assert_cold_equals_warm(corpus_all());
}

/// The generated Rust of `wj build <entry>` in `project`, by path; `None` when the build fails.
fn generated(project: &Path, entry: &str) -> Option<std::collections::BTreeMap<String, String>> {
    fn collect(dir: &Path, base: &Path, out: &mut std::collections::BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                collect(&p, base, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.insert(p.strip_prefix(base).unwrap().display().to_string(), std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let out = project.parent().unwrap().join("out");
    let _ = std::fs::remove_dir_all(&out);
    let o = Command::new(env!("CARGO_BIN_EXE_wj")).current_dir(project).args(["build", "--no-cargo", "--no-lint", entry, "-o"]).arg(&out).output().unwrap();
    if !o.status.success() {
        return None;
    }
    let mut files = std::collections::BTreeMap::new();
    collect(&out, &out, &mut files);
    Some(files)
}

/// Build each entry with an empty cache, then all of them one after the other in both orders on the cache they leave:
/// each must emit what it emitted alone.
fn assert_earlier_builds_do_not_matter(project: &Path, entries: &[&str]) {
    let cold: Vec<_> = entries
        .iter()
        .map(|e| {
            let _ = std::fs::remove_dir_all(project.join(".wj-cache"));
            generated(project, e).unwrap_or_else(|| panic!("wj build {e} fails"))
        })
        .collect();
    let mut diverged = Vec::new();
    for i in (0..entries.len()).rev().chain(0..entries.len()) {
        let warm = generated(project, entries[i]).unwrap_or_default();
        for (file, text) in &cold[i] {
            if warm.get(file) != Some(text) {
                let lines: Vec<_> = text.lines().zip(warm.get(file).map(String::as_str).unwrap_or("").lines()).filter(|(a, b)| a != b).take(2).collect();
                diverged.push(format!("wj build {}: {file}: {lines:#?}", entries[i]));
            }
        }
    }
    assert!(diverged.is_empty(), "the output depends on earlier builds:\n{}", diverged.join("\n"));
}

/// A module that takes a type through the directory module re-exporting it was generated before the module declaring
/// the type, so the first build did not know the type is `Copy` and borrowed it; the second build did know.
#[test]
fn a_type_reached_through_a_reexport_is_known_in_the_first_build() {
    let dir = tempfile::TempDir::new().unwrap();
    let p = dir.path().join("p");
    for (file, text) in [
        ("wj.toml", "[package]\nname = \"p\"\nversion = \"0.1.0\"\n"),
        ("src/main.wj", "use crate::domain::Limits\nuse crate::domain::count\n\nfn main() {\n    println(\"${count([\"a\"], Limits { max: 3 })}\")\n}\n"),
        ("src/domain/mod.wj", "pub mod commands\npub mod limits\npub use commands::count\npub use limits::Limits\n"),
        ("src/domain/limits.wj", "pub struct Limits { pub max: int }\n"),
        (
            "src/domain/commands.wj",
            "use crate::domain::Limits\n\npub fn count(rest: Vec<string>, limits: Limits) -> int {\n    if rest.len() == 0 { return none(rest, limits) }\n    rest.len() as int + limits.max\n}\n\nfn none(rest: Vec<string>, _limits: Limits) -> int { rest.len() as int }\n",
        ),
        ("tests/count_test.wj", "use crate::domain::Limits\nuse crate::domain::count\n\n@test\nfn counts() {\n    assert_eq(count([\"a\"], Limits { max: 1 }), 2)\n}\n"),
    ] {
        let f = p.join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    let first = generated(&p, "src/main.wj").unwrap();
    assert!(first["domain/commands.rs"].contains("_limits: Limits)"), "a Copy type is passed by value:\n{}", first["domain/commands.rs"]);
    assert_earlier_builds_do_not_matter(&p, &["src", "src/main.wj", "tests/count_test.wj"]);
}

/// Whole packages: modules that name each other through their directory module, a loose test, the crate root built
/// alone and the package built as a whole, on one cache.
#[test]
fn package_builds_do_not_depend_on_earlier_builds() {
    let apps = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/drift_corpus/eco/apps");
    for (app, entries) in [
        ("wj-scheduler", ["src", "src/main.wj", "tests/config_test.wj"].as_slice()),
        ("wj-webhook", ["src", "src/main.wj", "tests/webhook_test.wj"].as_slice()),
    ] {
        let dir = tempfile::TempDir::new().unwrap();
        let p = dir.path().join(app);
        copy_tree(&apps.join(app), &p);
        assert_earlier_builds_do_not_matter(&p, entries);
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if !src.is_dir() {
            std::fs::copy(&src, &dst).unwrap();
        } else if e.file_name() != ".wj-cache" && e.file_name() != "target" {
            copy_tree(&src, &dst);
        }
    }
}
