//! A decorator's meaning is asked of its declared kind (`Decorator::is(DecoratorKind::X)`, `Decorator::kind()`),
//! never decided by comparing its name with a string in the deciding layers. This gate reads the sources and fails
//! when such a comparison comes back; `DecoratorKind` (src/parser/ast/decorator_kind.rs) is the one spelling.

#[path = "common/arch_scan.rs"]
mod arch_scan;

use std::path::PathBuf;
use windjammer::parser::DecoratorKind;

const DECIDING_LAYERS: &[&str] = &["src/codegen/", "src/analyzer/", "src/ir/", "src/typing/", "src/type_inference/"];

/// The identifier whose `.name` is compared with a string literal on this line, if any.
fn compared_name_owner(line: &str) -> Option<&str> {
    let at = line.find(".name == \"").or_else(|| line.find(".name != \""))?;
    let head = &line[..at];
    let start = head.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |p| p + 1);
    Some(&head[start..])
}

/// Lines (1-based) that decide on a decorator by its name: a decorator binding's `.name` compared with `==` / `!=`,
/// or matched as a string, where the line or the two before it speak of a decorator.
fn name_decisions(raw: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = raw.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let window = lines[i.saturating_sub(2)..=i].join("\n").to_lowercase();
        let near_decorator = window.contains("decorator");
        let compared = match compared_name_owner(line) {
            Some("decorator" | "dec" | "deco") => true,
            Some("d" | "x") => near_decorator,
            _ => false,
        };
        let matched = near_decorator && line.contains(".name.as_str()") && window.contains("match");
        if compared || matched {
            out.push((i + 1, line.trim().to_string()));
        }
    }
    out
}

#[test]
fn the_deciding_layers_ask_the_decorator_kind_not_its_name() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for f in arch_scan::load_src_files(&root) {
        if !DECIDING_LAYERS.iter().any(|d| f.rel.starts_with(d)) {
            continue;
        }
        for (line, text) in name_decisions(&f.raw) {
            found.push(format!("{}:{line}: {text}", f.rel));
        }
    }
    assert!(
        found.is_empty(),
        "a decorator is decided by its name; ask `d.is(DecoratorKind::X)` or match on `d.kind()` instead:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_sees_each_form_of_a_name_decision() {
    let src = "fn f(func: &F) -> bool {\n    func.decorators.iter().any(|d| d.name == \"derive\")\n}\n\
               fn g(decorator: &D) -> u8 {\n    match decorator.name.as_str() {\n        _ => 0,\n    }\n}\n\
               fn h(func: &F) -> bool {\n    func.decorators.iter().any(|d| {\n        matches!(\n            d.name.as_str(),\n            \"a\"\n        )\n    })\n}\n\
               fn ok(func: &F) -> bool {\n    func.decorators.iter().any(|d| d.is(DecoratorKind::Derive)) && func.name == \"main\"\n}\n";
    let lines: Vec<usize> = name_decisions(src).into_iter().map(|(l, _)| l).collect();
    assert_eq!(lines, vec![2, 5, 12], "{:?}", name_decisions(src));
}

#[test]
fn every_decorator_kind_is_documented_by_one_name() {
    let names: std::collections::BTreeSet<&str> = DecoratorKind::ALL.iter().map(|k| k.name()).collect();
    assert_eq!(names.len(), DecoratorKind::ALL.len());
    for kind in DecoratorKind::ALL {
        assert_eq!(DecoratorKind::from_name(kind.name()), Some(*kind));
    }
}
