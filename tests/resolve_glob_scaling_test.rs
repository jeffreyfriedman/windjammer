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

//! Name resolution through glob imports grows polynomially with the number of `use x::*` lines of a module
//! (t-908260). Each glob path's first name is looked up in the module itself, and through the module's other globs;
//! resolving each glob afresh inside every lookup re-resolved the others once per route through them: factorial in
//! the globs (an 11-file tool with five globs per module spent about 800 s in `wj test`'s pre-test check). The gate
//! counts the resolver's work (`Collected::lookup_work`, no timing) for a module with K globs at two sizes.

#[path = "resolve_support.rs"]
mod support;
use support::*;

/// A script-shaped program: `k` sibling modules `m0..`, each with one function, and a module `hub` that glob-imports
/// every one of them (`use mI::*`, found through the root as sibling files are) and calls each function plus one name
/// no glob provides. Returns the resolver's work count.
fn work(k: usize) -> usize {
    let mut root = String::new();
    for i in 0..k {
        root.push_str(&format!("mod m{i}\n"));
    }
    root.push_str("mod hub\nfn main() { hub::run() }\n");
    let mut hub: String = (0..k).map(|i| format!("use m{i}::*\n")).collect();
    let calls: String = (0..k).map(|i| format!("    let x{i} = f{i}()\n")).collect();
    hub.push_str(&format!("pub fn run() {{\n{calls}    missing()\n}}\n"));
    let mods: Vec<(String, String)> = (0..k).map(|i| (format!("m{i}"), format!("pub fn f{i}() -> int {{ {i} }}\n"))).collect();
    let mut files: Vec<(&str, &str)> = vec![("", root.as_str()), ("hub", hub.as_str())];
    files.extend(mods.iter().map(|(m, s)| (m.as_str(), s.as_str())));
    let rp = resolve_files(&files);
    for i in 0..k {
        assert_def(&rp, "hub::run", &format!("f{i}"), &format!("m{i}::f{i}"));
    }
    rp.collected.lookup_work()
}

#[test]
fn glob_lookup_work_is_polynomial_in_the_globs_of_a_module() {
    let small = work(4);
    let large = work(8);
    // twice the globs: at most four times the work (quadratic) plus slack; the factorial walk did 1,680 times more.
    // Measured: clean 4 globs 76, 8 globs 340 (ratio 4.47); memo mutant 376 to 3340 (ratio 8.9). The limit, 6.5x
    // (`2 * large <= 13 * small`), sits between the two.
    assert!(2 * large <= 13 * small, "4 globs: {small} lookups; 8 globs: {large} lookups, more than 6.5x");
}

#[test]
fn glob_lookup_work_stays_bounded_at_sixteen_globs() {
    // the factorial walk never finishes here (16! routes); quadratic work is a few thousand lookups
    let k = 16;
    let w = work(k);
    assert!(w <= 40 * k * k, "{k} globs: {w} lookups, more than {}", 40 * k * k);
}

#[test]
fn a_glob_path_resolves_through_an_earlier_glob_of_the_same_module() {
    // `use adapters::*` brings `http` (a public child of adapters) into scope, and `use http::*` then names it, not
    // a root module of that name: the module's own scope wins over the root, as in a single lookup
    let rp = resolve_files(&[
        ("", "mod adapters\nmod hub\nfn main() { hub::run() }"),
        ("adapters", "pub mod http\n"),
        ("adapters::http", "pub fn serve() -> int { 1 }\n"),
        ("hub", "use adapters::*\nuse http::*\npub fn run() { let s = serve() }\n"),
    ]);
    assert_def(&rp, "hub::run", "serve", "adapters::http::serve");
}
