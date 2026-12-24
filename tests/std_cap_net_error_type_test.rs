//! `cap::Net`'s request methods return what the plain `std::http` client returns.
//!
//! A `cap::Net` value only checks the grant and then calls `http::get` and friends (windjammer-runtime `cap.rs`,
//! interpreter `std_cap.rs`), so its declared error type in std/cap.wj must be the one std/http.wj declares.
//! When the two drift, `wj check` accepts code written against the wrong type and only cargo (compiled) or the
//! interpreter at run time rejects it.

use std::path::Path;

fn read(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The return type text of `fn <name>(` in `src`, from the first `->` to the opening `{`.
fn return_type(src: &str, name: &str, after: &str) -> String {
    let start = src
        .find(after)
        .unwrap_or_else(|| panic!("`{after}` not found"));
    let body = &src[start..];
    let at = body
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("fn {name} not found after `{after}`"));
    let sig = &body[at..];
    let arrow = sig.find("->").expect("a return type");
    let brace = sig[arrow..].find('{').expect("a body");
    sig[arrow + 2..arrow + brace].trim().to_string()
}

#[test]
fn cap_net_methods_declare_the_error_type_of_std_http() {
    let cap = read("std/cap.wj");
    let http = read("std/http.wj");
    for name in ["get", "post", "put", "delete", "head"] {
        let want = return_type(&http, name, "// Simple HTTP Methods");
        let got = return_type(&cap, name, "impl Net {");
        assert_eq!(
            got, want,
            "std/cap.wj `Net::{name}` must return what std/http.wj `http::{name}` returns"
        );
    }
}
