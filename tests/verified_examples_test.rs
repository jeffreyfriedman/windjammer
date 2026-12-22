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

//! The verified example corpus (`examples/verified/*.wj`): every program's `// expect:` lines (an oracle
//! derived by hand or from a Python model, never copied from the interpreter) must equal the output of
//! `wj run --interpret`; `// rust: ok` programs must also compile with `wj build --no-cargo` + `rustc`
//! and print the same lines; every program is lint-clean; the manifest and docs index are not stale.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;
#[path = "common/ratchet.rs"]
mod ratchet;
use windjammer::agent_index::docs_search::{self, IndexSources};
use windjammer::agent_index::verified::{
    manifest_from_sources, parse_examples, ExampleHeader, RustStatus,
};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/verified")
}

/// The files of `dir` with extension `ext` (not recursive), as `(file name, text)`: the checkout as it is now, which
/// the gates compare with the copy compiled into the binary.
fn files_in(dir: &Path, ext: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for p in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if p.extension().and_then(|x| x.to_str()) == Some(ext) {
            out.push((
                p.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read_to_string(&p).unwrap(),
            ));
        }
    }
    out
}

/// The corpus in the checkout, sorted by file name, with parsed headers.
fn load_examples(dir: &Path) -> std::io::Result<Vec<(ExampleHeader, String)>> {
    Ok(parse_examples(&files_in(dir, "wj")))
}

/// `std/**/*.wj` under `dir`, as `(path relative to std/, text)`.
fn std_files(std: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    for p in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if p.is_dir() {
            std_files(std, &p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("wj") {
            let rel = p
                .strip_prefix(std)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, fs::read_to_string(&p).unwrap()));
        }
    }
}

/// The docs-index sources as the checkout holds them now.
fn tree_sources(root: &Path) -> IndexSources {
    let mut std = Vec::new();
    std_files(&root.join("std"), &root.join("std"), &mut std);
    IndexSources {
        std,
        builtins: fs::read_to_string(root.join("agent_index/builtins.txt")).unwrap(),
        examples: files_in(&dir(), "wj"),
        guides: files_in(&root.join("docs/agent"), "md"),
    }
}

fn lines(o: &Output) -> Vec<String> {
    let s = String::from_utf8_lossy(&o.stdout).to_string();
    s.lines().map(|l| l.to_string()).collect()
}

/// Compare observed output with the header; returns a description of the first difference.
fn compare(h: &ExampleHeader, got: &[String], exit: i32) -> Option<String> {
    if exit != h.exit {
        return Some(format!("{}: exit {} (expected {})", h.name, exit, h.exit));
    }
    if got != h.expect.as_slice() {
        return Some(format!("{}: expected {:?}, got {:?}", h.name, h.expect, got));
    }
    None
}

fn parallel<T: Send + 'static>(items: Vec<T>, f: impl Fn(T) -> Option<String> + Send + Sync + 'static) -> Vec<String> {
    use std::sync::{Arc, Mutex};
    let f = Arc::new(f);
    let queue = Arc::new(Mutex::new(items));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (q, fl, f) = (queue.clone(), failures.clone(), f.clone());
            std::thread::spawn(move || loop {
                let item = q.lock().unwrap().pop();
                match item {
                    Some(i) => {
                        if let Some(msg) = f(i) {
                            fl.lock().unwrap().push(msg);
                        }
                    }
                    None => break,
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    let mut v = failures.lock().unwrap().clone();
    v.sort();
    v
}

fn run_example(h: &ExampleHeader, path: &Path) -> Option<String> {
    if h.is_test() {
        let o = Command::new(WJ).args(["test", "--interpret"]).arg(path).output().unwrap();
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        let want_pass = h.tests_passed.unwrap_or(0);
        let want_fail = h.tests_failed.unwrap_or(0);
        let summary = format!("{} passed; {} failed", want_pass, want_fail);
        if !text.contains(&summary) {
            return Some(format!("{}: expected `{}` in `{}`", h.name, summary, text.lines().last().unwrap_or("")));
        }
        let code = o.status.code().unwrap_or(-1);
        if code != h.exit {
            return Some(format!("{}: exit {} (expected {})", h.name, code, h.exit));
        }
        return None;
    }
    // `// allow:` lines are the capabilities the example needs (it runs under the default sandbox, ADR-0021)
    let allow: Vec<&str> = h.allow.iter().flat_map(|a| ["--allow", a.as_str()]).collect();
    let o = Command::new(WJ).args(["run", "--interpret"]).args(allow).arg(path).output().unwrap();
    compare(h, &lines(&o), o.status.code().unwrap_or(-1))
}

#[test]
fn corpus_is_large_and_well_formed() {
    let ex = load_examples(&dir()).unwrap();
    assert!(ex.len() >= 150, "need >= 150 verified programs, have {}", ex.len());
    let mut problems = Vec::new();
    for (h, _) in &ex {
        if h.tags.is_empty() {
            problems.push(format!("{}: missing // tags:", h.name));
        }
        if h.is_test() {
            if h.tests_passed.is_none() {
                problems.push(format!("{}: test file needs // tests-passed:", h.name));
            }
        } else {
            if h.expect.is_empty() {
                problems.push(format!("{}: no // expect: lines (a program must have an oracle)", h.name));
            }
            if h.rust == RustStatus::NotApplicable {
                problems.push(format!("{}: missing // rust: ok|gap header", h.name));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let tags: std::collections::HashSet<_> = ex.iter().flat_map(|(h, _)| h.tags.clone()).collect();
    for needed in ["vec", "hashmap", "option", "result", "trait", "enum", "closures", "iterators", "pipe", "strings", "testing", "modules"] {
        assert!(tags.contains(needed), "corpus must cover tag `{}`", needed);
    }
}

#[test]
fn every_program_matches_its_oracle_in_the_interpreter() {
    let ex = load_examples(&dir()).unwrap();
    let items: Vec<ExampleHeader> = ex.into_iter().map(|(h, _)| h).collect();
    let failures = parallel(items, |h| {
        let p = dir().join(format!("{}.wj", h.name));
        run_example(&h, &p)
    });
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// The corpus runs on every OS, so no program names a place only Unix has: scratch files go in `env::temp_dir()`
/// (granted as `$TMP/..`). `/tmp` is not the temp directory on macOS, and on Windows it is a folder at the root of the
/// current drive that exists only when something else happened to create it, so a program writing there passed or
/// failed by test order.
#[test]
fn every_program_is_location_free() {
    let mut problems = Vec::new();
    for (h, src) in load_examples(&dir()).unwrap() {
        for a in &h.allow {
            if a.split_once('=').is_some_and(|(_, pat)| pat.trim().starts_with("/tmp")) {
                problems.push(format!("{}: `// allow: {a}` names /tmp; grant `$TMP/..` and use env::temp_dir()", h.name));
            }
        }
        if src.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| l.contains("\"/tmp/") || l.contains("\"/tmp\"")) {
            problems.push(format!("{}: a string names /tmp; build the path from env::temp_dir()", h.name));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_program_is_lint_clean() {
    let ex = load_examples(&dir()).unwrap();
    let items: Vec<String> = ex.into_iter().map(|(h, _)| h.name).collect();
    let failures = parallel(items, |name| {
        let p = dir().join(format!("{}.wj", name));
        let o = Command::new(WJ).args(["lint", "--strict"]).arg(&p).output().unwrap();
        if o.status.success() {
            None
        } else {
            Some(format!("{}: lint: {}", name, String::from_utf8_lossy(&o.stdout).lines().take(3).collect::<Vec<_>>().join(" | ")))
        }
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `wj build --no-cargo` + `rustc`; None when rustc is unavailable.
fn compiled(h: &ExampleHeader, path: &Path) -> Result<Vec<String>, String> {
    let d = TempDir::new().unwrap();
    let f = d.path().join("test.wj");
    fs::copy(path, &f).unwrap();
    fs::create_dir_all(d.path().join("build")).unwrap();
    let b = Command::new(WJ).args(["build", "--target", "rust", "--no-cargo"]).arg(&f).current_dir(d.path()).output().unwrap();
    if !b.status.success() {
        return Err(format!("{}: wj build failed: {}", h.name, String::from_utf8_lossy(&b.stderr).chars().take(300).collect::<String>()));
    }
    let bin = d.path().join("bin");
    let r = Command::new("rustc")
        .arg(d.path().join("build/test.rs"))
        .arg("-o")
        .arg(&bin)
        .args(["--edition", "2021", "-A", "warnings"])
        .output()
        .unwrap();
    if !r.status.success() {
        return Err(format!("{}: rustc failed: {}", h.name, String::from_utf8_lossy(&r.stderr).chars().take(300).collect::<String>()));
    }
    let o = Command::new(&bin).output().unwrap();
    Ok(lines(&o))
}

/// Ratchet CEILING: the compiled-path gap count may not exceed this. Fewer gaps print `can tighten`
/// (scripts/ratchet-tighten.sh lowers it); raising it is a deliberate, reviewed edit with a reason.
/// North star: zero (`// rust: gap` must disappear from the corpus).
const MAX_RUST_GAPS: usize = 29;

#[test]
fn rust_gap_count_stays_within_ceiling() {
    let all = load_examples(&dir()).unwrap();
    let gaps = all.iter().filter(|(h, _)| matches!(h.rust, RustStatus::Gap(_))).count();
    ratchet::assert_ratchet("rust: gap programs", gaps, MAX_RUST_GAPS, || "a regression moved a program back to `rust: gap`".to_string());
}

#[test]
fn rust_ok_programs_compile_and_match() {
    if Command::new("rustc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("rustc not available: skipping");
        return;
    }
    let all = load_examples(&dir()).unwrap();
    let items: Vec<ExampleHeader> = all.into_iter().map(|(h, _)| h).filter(|h| h.rust == RustStatus::Ok).collect();
    assert!(items.len() >= 50, "expected a substantial compiled-path corpus, have {}", items.len());
    let failures = parallel(items, |h| {
        let p = dir().join(format!("{}.wj", h.name));
        match compiled(&h, &p) {
            Ok(out) => compare(&h, &out, h.exit),
            Err(e) => Some(e),
        }
    });
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// Opt-in ratchet: `WJ_VERIFY_GAPS=1` lists `// rust: gap` programs that now compile and match, so their
/// header can be promoted to `// rust: ok`.
#[test]
fn rust_gap_programs_are_reported_when_fixed() {
    if std::env::var("WJ_VERIFY_GAPS").is_err() {
        return;
    }
    let all = load_examples(&dir()).unwrap();
    let items: Vec<ExampleHeader> = all.into_iter().map(|(h, _)| h).filter(|h| matches!(h.rust, RustStatus::Gap(_))).collect();
    let fixed = parallel(items, |h| {
        let p = dir().join(format!("{}.wj", h.name));
        match compiled(&h, &p) {
            Ok(out) if compare(&h, &out, h.exit).is_none() => Some(format!("{} now compiles: change its header to `// rust: ok`", h.name)),
            _ => None,
        }
    });
    for f in &fixed {
        eprintln!("{}", f);
    }
}

#[test]
fn harness_rejects_wrong_output() {
    let h = windjammer::agent_index::verified::parse_header("x", "// tags: a\n// expect: 1\n// expect: 2\n");
    assert!(compare(&h, &["1".into(), "2".into()], 0).is_none());
    assert!(compare(&h, &["1".into(), "3".into()], 0).is_some(), "wrong line must fail");
    assert!(compare(&h, &["1".into()], 0).is_some(), "missing line must fail");
    assert!(compare(&h, &["1".into(), "2".into()], 101).is_some(), "wrong exit must fail");
}

#[test]
fn manifest_and_docs_index_are_fresh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // The manifest is build output (`wj agent-index -o DIR` writes DIR/verified_manifest.json), so the gate checks the
    // generator: it renders identically twice and lists every example file once, in file-name order.
    let manifest = || manifest_from_sources(&files_in(&dir(), "wj"));
    assert_eq!(
        manifest(),
        manifest(),
        "the verified-example manifest must render identically twice"
    );
    assert_eq!(
        manifest_problems(&manifest(), &example_files()),
        Vec::<String>::new()
    );
    // `wj agent-index` builds it from the examples compiled into the binary: the same manifest as the tree's.
    assert_eq!(
        manifest_from_sources(&IndexSources::embedded().examples),
        manifest(),
        "embedded manifest"
    );
    // docs_index.json is build output (gitignored): `wj docs` and `wj agent-index` build it from the embedded sources, so
    // the gate is that the render is deterministic and equals the index of the checkout's sources.
    let tree = docs_search::index_of(tree_sources(root));
    assert_eq!(
        docs_search::embedded_index(),
        docs_search::embedded_index(),
        "the docs index must render identically twice"
    );
    assert_eq!(
        docs_search::embedded_index(),
        tree,
        "the binary's docs index differs from the checkout's: a source is not embedded"
    );
    // red: an index missing one source (the agent guides) differs from the checkout's
    let mut partial = tree_sources(root);
    partial.guides.clear();
    assert_ne!(
        docs_search::index_of(partial),
        tree,
        "the comparison sees a missing source"
    );
}

/// `*.wj` file names in the corpus, sorted.
fn example_files() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
        .filter(|n| n.ends_with(".wj"))
        .collect();
    names.sort();
    names
}

/// What is wrong with a manifest render: its `count` or its `file` list differs from the corpus.
fn manifest_problems(manifest: &serde_json::Value, files: &[String]) -> Vec<String> {
    let listed: Vec<String> = manifest["examples"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| e["file"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    if manifest["count"].as_u64() != Some(files.len() as u64) {
        out.push(format!(
            "count is {} but the corpus has {} files",
            manifest["count"],
            files.len()
        ));
    }
    if listed != files {
        out.push(format!(
            "listed files differ from the corpus: listed {} of {}",
            listed.len(),
            files.len()
        ));
    }
    out
}

/// Must-fail: a manifest generator that drops an example, or miscounts, is caught.
#[test]
fn manifest_generator_that_drops_an_example_is_caught() {
    let files = example_files();
    let mut dropped = manifest_from_sources(&files_in(&dir(), "wj"));
    dropped["examples"].as_array_mut().unwrap().remove(0);
    assert_eq!(
        manifest_problems(&dropped, &files).len(),
        1,
        "a dropped example must be reported"
    );
    let mut miscounted = manifest_from_sources(&files_in(&dir(), "wj"));
    miscounted["count"] = serde_json::json!(files.len() + 1);
    assert_eq!(
        manifest_problems(&miscounted, &files).len(),
        1,
        "a wrong count must be reported"
    );
}
