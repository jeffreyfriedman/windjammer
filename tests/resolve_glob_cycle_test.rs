//! Modules that glob-import each other resolve each other's names, and a name only one of them can reach, from both sides.
//! That keeping the answers of a cycle changes none of them is held by `shared_answers_are_the_answers_of_a_walk_on_its_own`
//! (src/resolve/lookup_walk.rs).

#[path = "resolve_support.rs"]
mod support;
use support::*;
use windjammer::resolve::{Found, Ns};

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

/// The program's definitions that `name` means as a type or module in `module`, by path.
fn meant(files: &[(&str, &str)], module: &str, name: &str) -> Vec<String> {
    let rp = resolve_files(files);
    let c = &rp.collected;
    c.lookup(def(&rp, module), name, Ns::Type)
        .iter()
        .filter_map(|f| match f {
            Found::Def(d) => Some(c.defs.get(*d).path.clone()),
            Found::External(_) => None,
        })
        .collect()
}

#[test]
fn an_import_named_like_the_module_it_goes_through_does_not_make_the_module_ambiguous() {
    // `use x::T as x` in `b` needs `x` to find `x`; must-fail: drop `!in_cycle` in `root_gives_the_same`
    let files = [
        ("", "mod b\npub mod c\npub use b::*\nuse crate::c::*\npub struct T { n: int }"),
        ("b", "pub mod x\nuse x::T as x\npub use super::*\nuse std::http::*"),
        ("c", "mod y\npub use self::*\npub fn f() -> int { 0 }"),
        ("b::x", "use outer::left::*\npub struct T { n: int }"),
        ("c::y", "pub use std::http::a\nuse self::*\npub use outer::left::*"),
    ];
    assert_eq!(meant(&files, "b", "x"), ["b::x"]);
}
