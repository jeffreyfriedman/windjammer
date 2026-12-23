//! The resolver's lookup memo (`src/resolve/guard.rs`, t-908260) must not change an answer. Every program here is
//! resolved with the memo on and with it off (`resolve_program_unmemoized`), and everything the resolver reports is
//! compared, then every (module, name, namespace) lookup in two orders (`assert_memo_equivalent` in
//! resolve_support.rs). The inline programs of the other resolve suites go through the same comparison, because
//! `resolve_files` runs it.
//!
//! Import cycles are the hard case. A lookup already in flight answers nothing to a lookup below it, so in a cycle
//! an answer can depend on where the cycle was entered, and several rules fall back on an empty answer (the program
//! root for a path's first name, globs after direct items, an external glob for a name no module has). The memo may
//! therefore keep only answers computed with no cut anywhere below them.

#[path = "resolve_support.rs"]
mod support;
use std::path::{Path, PathBuf};
use support::*;
use windjammer::lexer::Lexer;
use windjammer::parser::Parser;
use windjammer::resolve::ParsedFile;

const CORPORA: &[&str] = &["tests/fixtures/library_multipass", "tests/windjammer_tests", "tests/fixtures/resolve"];

fn collect_wj(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_wj(&p, out);
        } else if p.extension().is_some_and(|e| e == "wj") {
            out.push(p);
        }
    }
}

fn parsed(files: &[(&str, &str)]) -> Vec<ParsedFile<'static>> {
    files
        .iter()
        .map(|(m, src)| {
            let path: Vec<String> = m.split("::").filter(|s| !s.is_empty()).map(String::from).collect();
            ParsedFile::new(path, format!("{m}.wj").into(), parse(src))
        })
        .collect()
}

/// Two modules that glob-import each other, names on both sides, and a third module only `b` globs: `a::fc` is
/// reachable only through the cycle and that third glob.
const MUTUAL: &[(&str, &str)] = &[
    ("", "mod a\nmod b\nmod c\nfn main() { a::run(); b::run(); let x = a::fc(); let y = b::fa(); let z = a::fb() }"),
    ("a", "pub use crate::b::*\npub fn fa() -> int { 1 }\npub fn both() -> int { 10 }\npub fn run() { fa(); fb(); fc(); both(); missing() }"),
    ("b", "pub use crate::a::*\npub use crate::c::*\npub fn fb() -> int { 2 }\npub fn both() -> int { 20 }\npub fn run() { fa(); fb(); fc(); both(); missing() }"),
    ("c", "pub fn fc() -> int { 3 }\npub struct Third { n: int }"),
];

/// The same cycle written as sibling files name each other (`use b::*`: the first name is found through the root).
const MUTUAL_SIBLING: &[(&str, &str)] = &[
    ("", "mod a\nmod b\nmod c\nfn main() { a::run(); b::run() }"),
    ("a", "use b::*\npub fn fa() -> int { 1 }\npub fn run() { fa(); fb(); fc(); c::fc(); missing() }"),
    ("b", "use a::*\nuse c::*\npub fn fb() -> int { 2 }\npub fn run() { fa(); fb(); fc(); a::fa(); missing() }"),
    ("c", "pub fn fc() -> int { 3 }"),
];

/// Each side of the cycle also globs something outside the program: a name no module has is answered by an
/// external glob, and which one depends on where the cycle is entered.
const MUTUAL_EXTERNAL: &[(&str, &str)] = &[
    ("", "mod a\nmod b\nfn main() { a::run(); b::run(); let x = a::elsewhere(); let y = b::elsewhere() }"),
    ("a", "pub use crate::b::*\npub use outer_one::left::*\npub fn fa() -> int { 1 }\npub fn run() { fa(); fb(); elsewhere(); other() }"),
    ("b", "pub use crate::a::*\npub use outer_two::right::*\npub fn fb() -> int { 2 }\npub fn run() { other(); elsewhere(); fa(); fb() }"),
];

/// A three-module ring with a named import through it and a glob whose first name another glob provides.
const RING: &[(&str, &str)] = &[
    ("", "mod a\nmod b\nmod c\nfn main() { a::run(); b::run(); c::run() }"),
    ("a", "pub use crate::b::*\npub mod inner\npub fn fa() -> int { 1 }\npub fn run() { fb(); fc(); deep(); picked() }"),
    ("a::inner", "pub fn deep() -> int { 4 }"),
    ("b", "pub use crate::c::*\nuse crate::a::fa as picked\npub fn fb() -> int { 2 }\npub fn run() { fa(); fc(); deep(); picked() }"),
    ("c", "pub use crate::a::*\npub use inner::*\npub fn fc() -> int { 3 }\npub fn run() { fa(); fb(); deep(); inner::deep() }"),
];

/// A module that globs itself and its parent, and a child that globs back up.
const SELF_AND_PARENT: &[(&str, &str)] = &[
    ("", "mod outer\nuse outer::*\npub fn top() -> int { 0 }\nfn main() { mid(); low(); kid::low(); outer::kid::mid() }"),
    ("outer", "pub mod kid\npub use self::*\npub use kid::*\npub use super::*\npub fn mid() -> int { 1 }\npub fn run() { top(); low(); mid() }"),
    ("outer::kid", "pub use super::*\npub use crate::*\npub fn low() -> int { 2 }\npub fn run() { top(); mid(); low(); outer::mid() }"),
];

const CYCLES: &[(&str, &[(&str, &str)])] = &[
    ("mutual", MUTUAL),
    ("mutual_sibling", MUTUAL_SIBLING),
    ("mutual_external", MUTUAL_EXTERNAL),
    ("ring", RING),
    ("self_and_parent", SELF_AND_PARENT),
];

#[test]
fn the_memo_changes_nothing_in_a_mutual_glob_cycle() {
    for (name, files) in CYCLES {
        let compared = assert_memo_equivalent(&parsed(files), name);
        assert!(compared > 0, "{name}: no lookups compared");
    }
}

#[test]
fn the_mutual_cycle_resolves_names_from_both_sides() {
    // the fixture is a real cycle whose lookups succeed through it (not two modules that fail to import each other)
    let rp = resolve_files(MUTUAL);
    for f in ["a::run", "b::run"] {
        assert_def(&rp, f, "fa", "a::fa");
        assert_def(&rp, f, "fb", "b::fb");
        assert_def(&rp, f, "fc", "c::fc");
    }
    assert_def(&rp, "a::run", "both", "a::both");
    assert_def(&rp, "b::run", "both", "b::both");
    assert_def(&rp, "main", "a::fc", "c::fc");
    assert_def(&rp, "main", "b::fa", "a::fa");
    let rp = resolve_files(MUTUAL_SIBLING);
    assert_def(&rp, "a::run", "fc", "c::fc");
    assert_def(&rp, "b::run", "fa", "a::fa");
}

#[test]
fn the_memo_changes_nothing_in_the_fixture_corpora() {
    let (mut programs, mut lookups) = (0, 0);
    for root in CORPORA {
        let mut files = Vec::new();
        collect_wj(&Path::new(env!("CARGO_MANIFEST_DIR")).join(root), &mut files);
        assert!(!files.is_empty(), "no fixtures found under {root}");
        for f in files {
            let Ok(src) = std::fs::read_to_string(&f) else { continue };
            let tokens = Lexer::new(&src).tokenize_with_locations();
            let parser = Box::leak(Box::new(Parser::new_with_source(tokens, f.display().to_string(), src)));
            // negative fixtures exist: the parser rejects them
            let Ok(program) = parser.parse() else { continue };
            let program = &*Box::leak(Box::new(program));
            lookups += assert_memo_equivalent(&[ParsedFile::new(Vec::new(), f.clone(), program)], &f.display().to_string());
            programs += 1;
        }
    }
    eprintln!("[resolve memo] {programs} fixture programs, {lookups} lookups compared with the memo on and off");
    assert!(programs > 100, "only {programs} fixture programs resolved");
}
