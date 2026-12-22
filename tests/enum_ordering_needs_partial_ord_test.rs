//! `a < b` on a project enum (or struct) passes `wj check` only when the type declares `PartialOrd` (`@derive(..)` or
//! an `impl` block), the rule of the Rust build (E0369 otherwise), so the Go and JS backends, which can order any
//! enum, never run a program Rust refuses.

use std::path::Path;
use windjammer::check::check_sources;

fn errors(src: &str) -> Vec<(String, String)> {
    check_sources(Path::new("."), &[("main.wj".to_string(), src.to_string())])
        .into_iter()
        .filter(|d| d.is_error() && d.code.starts_with("WJ"))
        .map(|d| (d.code.clone(), d.message.clone()))
        .collect()
}

const MAIN: &str = "fn main() {\n    let a = Level::Low\n    let b = Level::High\n    println(\"${a < b}\")\n}\n";

#[test]
fn check_refuses_less_than_on_an_enum_without_partial_ord() {
    let errs = errors(&format!("enum Level {{ Low, High }}\n{MAIN}"));
    assert!(
        errs.contains(&("WJ0017".to_string(), "trait bound not satisfied: `Level: PartialOrd`".to_string())),
        "got {errs:?}"
    );
}

#[test]
fn check_refuses_every_ordering_operator_on_a_struct_without_partial_ord() {
    for op in ["<", "<=", ">", ">="] {
        let src = format!("struct V {{ x: int }}\nfn main() {{\n    let a = V {{ x: 1 }}\n    let b = V {{ x: 2 }}\n    println(\"${{a {op} b}}\")\n}}\n");
        let errs = errors(&src);
        assert!(errs.iter().any(|(c, m)| c == "WJ0017" && m.contains("`V: PartialOrd`")), "{op}: {errs:?}");
    }
}

#[test]
fn check_accepts_ordering_on_a_type_that_declares_partial_ord() {
    let derived = format!("@derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)\nenum Level {{ Low, High }}\n{MAIN}");
    assert_eq!(errors(&derived), vec![], "derived");
    let written = format!(
        "enum Level {{ Low, High }}\nimpl PartialOrd for Level {{ fn partial_cmp(self, o: Level) -> Option<Ordering> {{ None }} }}\n{MAIN}"
    );
    let errs = errors(&written);
    assert!(!errs.iter().any(|(_, m)| m.contains("PartialOrd`")), "impl: {errs:?}");
}

#[test]
fn check_leaves_equality_on_an_enum_alone() {
    let src = "enum Level { Low, High }\nfn main() {\n    let a = Level::Low\n    let b = Level::High\n    println(\"${a == b}\")\n}\n";
    assert_eq!(errors(src), vec![]);
}
