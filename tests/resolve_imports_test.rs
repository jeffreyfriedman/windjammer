//! Resolver scopes: imports, aliases, globs, re-exports, `crate::`/`super::`/`self::`, nesting.
#[path = "resolve_support.rs"]
mod support;
use support::*;
use windjammer::resolve::{DiagnosticKind, Res};

#[test]
fn explicit_import_and_alias() {
    let rp = resolve_files(&[
        ("", "mod util\nuse util::double\nuse util::triple as t3\nfn main() { let a = double(1); let b = t3(1) }"),
        ("util", "pub fn double(x: int) -> int { x }\npub fn triple(x: int) -> int { x }"),
    ]);
    assert_def(&rp, "main", "double", "util::double");
    assert_def(&rp, "main", "t3", "util::triple");
}

#[test]
fn braced_import_and_module_import() {
    let rp = resolve_files(&[
        ("", "mod util\nuse util::{double, triple}\nuse util\nfn main() { let a = double(1); let b = triple(1); let c = util::double(2) }"),
        ("util", "pub fn double(x: int) -> int { x }\npub fn triple(x: int) -> int { x }"),
    ]);
    assert_def(&rp, "main", "double", "util::double");
    assert_def(&rp, "main", "triple", "util::triple");
    assert_def(&rp, "main", "util::double", "util::double");
}

#[test]
fn glob_import_and_explicit_shadows_glob() {
    let rp = resolve_files(&[
        (
            "",
            "mod a\nmod b\nuse a::*\nuse b::pick\nfn main() { let x = only_a(); let y = pick() }",
        ),
        (
            "a",
            "pub fn only_a() -> int { 1 }\npub fn pick() -> int { 1 }",
        ),
        ("b", "pub fn pick() -> int { 2 }"),
    ]);
    assert_def(&rp, "main", "only_a", "a::only_a");
    assert_def(&rp, "main", "pick", "b::pick");
}

#[test]
fn two_globs_with_same_name_are_ambiguous() {
    let rp = resolve_files(&[
        (
            "",
            "mod a\nmod b\nuse a::*\nuse b::*\nfn main() { let y = pick() }",
        ),
        ("a", "pub fn pick() -> int { 1 }"),
        ("b", "pub fn pick() -> int { 2 }"),
    ]);
    assert!(matches!(res(&rp, "main", "pick"), Res::Ambiguous(v) if v.len() == 2));
    assert!(rp
        .report
        .diagnostics
        .iter()
        .any(|d| d.kind == DiagnosticKind::AmbiguousCall));
}

#[test]
fn local_item_conflicting_with_import_is_ambiguous() {
    let rp = resolve_files(&[
        ("", "mod a\nuse a::go\nfn go() {}\nfn main() { go() }"),
        ("a", "pub fn go() {}"),
    ]);
    assert!(matches!(res(&rp, "main", "go"), Res::Ambiguous(_)));
}

#[test]
fn pub_use_reexport_chain() {
    let rp = resolve_files(&[
        ("", "mod api\nuse api::helper\nfn main() { helper() }"),
        ("api", "mod inner\npub use inner::helper"),
        ("api::inner", "pub fn helper() {}"),
    ]);
    assert_def(&rp, "main", "helper", "api::inner::helper");
}

#[test]
fn reexport_through_glob_chain() {
    let rp = resolve_files(&[
        ("", "mod api\nuse api::*\nfn main() { helper() }"),
        ("api", "mod inner\npub use inner::*"),
        ("api::inner", "pub fn helper() {}"),
    ]);
    assert_def(&rp, "main", "helper", "api::inner::helper");
}

#[test]
fn crate_super_self_paths() {
    let rp = resolve_files(&[
        ("", "mod a\nfn top() {}\nfn main() {}"),
        (
            "a",
            "mod b\npub fn up() {}\nfn f() { crate::top(); b::deep(); }",
        ),
        (
            "a::b",
            "pub fn deep() { super::up(); crate::a::up(); }\nuse self::deep as d2\nfn g() { d2() }",
        ),
    ]);
    assert_def(&rp, "a::f", "crate::top", "top");
    assert_def(&rp, "a::f", "b::deep", "a::b::deep");
    assert_def(&rp, "a::b::deep", "super::up", "a::up");
    assert_def(&rp, "a::b::deep", "crate::a::up", "a::up");
    assert_def(&rp, "a::b::g", "d2", "a::b::deep");
}

#[test]
fn use_super_and_relative_imports() {
    let rp = resolve_files(&[
        ("", "mod a\nfn main() {}"),
        ("a", "mod b\npub fn up() {}"),
        (
            "a::b",
            "use super::up\nuse crate::a::up as up2\nfn f() { up(); up2() }",
        ),
    ]);
    assert_def(&rp, "a::b::f", "up", "a::up");
    assert_def(&rp, "a::b::f", "up2", "a::up");
}

#[test]
fn inline_nested_modules_with_same_names() {
    let rp = resolve_one(
        r#"
mod a { pub fn new() {} pub mod inner { pub fn new() {} pub fn go() { new() } } }
mod b { pub fn new() {} }
fn main() { a::new(); a::inner::new(); b::new() }
"#,
    );
    assert_def(&rp, "main", "a::new", "a::new");
    assert_def(&rp, "main", "a::inner::new", "a::inner::new");
    assert_def(&rp, "main", "b::new", "b::new");
    assert_def(&rp, "a::inner::go", "new", "a::inner::new");
}

#[test]
fn imported_type_assoc_and_enum_variants() {
    let rp = resolve_files(&[
        ("", "mod m\nuse m::Shape\nuse m::Color::*\nfn main() { let a = Shape::make(); let b = Red(1); let c = m::Color::Red(2) }"),
        ("m", "pub struct Shape {}\nimpl Shape { pub fn make() -> Shape { Shape {} } }\npub enum Color { Red(int), Blue }"),
    ]);
    assert_def(&rp, "main", "Shape::make", "m::Shape::make");
    assert_def(&rp, "main", "Red", "m::Color::Red");
    assert_def(&rp, "main", "m::Color::Red", "m::Color::Red");
}

#[test]
fn type_alias_resolves_assoc_fns() {
    let rp = resolve_one(
        "struct S {}\nimpl S { fn mk() -> S { S {} } }\ntype Alias = S\nfn main() { Alias::mk() }",
    );
    assert_def(&rp, "main", "Alias::mk", "S::mk");
}

#[test]
fn unresolvable_internal_import_is_diagnosed_external_is_not() {
    let rp = resolve_files(&[
        (
            "",
            "mod a\nuse a::missing\nuse std::fs\nuse serde::Json\nfn main() {}",
        ),
        ("a", "pub fn present() {}"),
    ]);
    let bad: Vec<_> = rp
        .report
        .diagnostics
        .iter()
        .filter(|d| d.kind == DiagnosticKind::BadImport)
        .collect();
    assert_eq!(bad.len(), 1, "{bad:?}");
}

#[test]
fn import_cycles_terminate() {
    let rp = resolve_files(&[
        ("", "mod a\nmod b\nfn main() { x() }\nuse a::*"),
        ("a", "use b::*"),
        ("b", "use a::*"),
    ]);
    assert!(rp.report.unresolved >= 1);
}

#[test]
fn module_path_from_file_layout() {
    use std::path::Path;
    use windjammer::resolve::module_path_from_file as m;
    let root = Path::new("/p/src");
    assert_eq!(m(root, Path::new("/p/src/main.wj")), Vec::<String>::new());
    assert_eq!(m(root, Path::new("/p/src/a/b.wj")), vec!["a", "b"]);
    assert_eq!(m(root, Path::new("/p/src/a/mod.wj")), vec!["a"]);
}

/// A `use` in a function body binds its name in that block: a call resolves to the imported item, not to an
/// opaque local, and other functions do not see the name.
#[test]
fn an_import_in_a_body_resolves_to_its_target_in_its_block_only() {
    let rp = resolve_files(&[
        (
            "",
            "mod util\nfn double(x: int) -> int { x }\nfn a() { use util::double\n use util as u\n let p = double(1)\n let q = u::triple(1) }\nfn b() { if true { use util::*\n let p = triple(1) }\n let q = double(1) }\nfn c() { use util::triple\n if true { let triple = |x| x\n let p = triple(1) } }\nfn d(triple: fn(int) -> int) { use util::triple\n let p = triple(1) }",
        ),
        ("util", "pub fn double(x: int) -> int { x }\npub fn triple(x: int) -> int { x }"),
    ]);
    assert_def(&rp, "a", "double", "util::double");
    assert_def(&rp, "a", "u::triple", "util::triple");
    assert_def(&rp, "b", "triple", "util::triple");
    assert_def(&rp, "b", "double", "double");
    assert_eq!(call(&rp, "c", "triple").res, Res::Local("triple".into()));
    assert_def(&rp, "d", "triple", "util::triple");
}

#[test]
fn an_import_in_a_body_of_something_outside_the_program_keeps_its_path() {
    let rp = resolve_one(
        "fn a() { use std::fs::write\n write(\"a\", \"b\") }\nfn b() { use std::fs\n use fs::write as w\n w(\"a\", \"b\") }\nfn c() { use std::fs::*\n write(\"a\", \"b\")\n println(\"x\") }\nfn d() { use std::fs\n fs.write(\"a\", \"b\") }",
    );
    let outside = |f: &str, callee: &str| match &call(&rp, f, callee).res {
        Res::Unresolved(windjammer::resolve::Reason::External(p)) => p.clone(),
        other => panic!("{f}: {callee}: {other:?}"),
    };
    assert_eq!(outside("a", "write"), "std::fs::write");
    assert_eq!(outside("b", "w"), "std::fs::write");
    assert_eq!(outside("c", "write"), "std::fs::write");
    assert_eq!(outside("d", "fs::write"), "std::fs");
    assert_eq!(call(&rp, "c", "println").res, Res::Prim("println".into()));
}

/// The import counts for its whole block, above the line that writes it too, and for nothing after the block.
#[test]
fn an_import_in_a_body_counts_for_its_whole_block() {
    let rp = resolve_files(&[
        ("", "mod util\nfn pick() -> int { 1 }\nfn a() { let p = pick()\n use util::pick }\nfn b() { if true { use util::pick }\n let p = pick() }"),
        ("util", "pub fn pick() -> int { 2 }"),
    ]);
    assert_def(&rp, "a", "pick", "util::pick");
    assert_def(&rp, "b", "pick", "pick");
}

/// A glob in a body brings in what the module offers, not its private items or the imports it made for itself.
#[test]
fn a_glob_in_a_body_does_not_bring_in_private_names() {
    let rp = resolve_files(&[
        ("", "mod util\nmod other\nfn helper() -> int { 1 }\nfn pick() -> int { 1 }\nfn main() { use util::*\n let a = helper()\n let b = pick()\n let c = open() }"),
        ("util", "use other::pick\nfn helper() -> int { 2 }\npub fn open() -> int { helper() + pick() }"),
        ("other", "pub fn pick() -> int { 3 }"),
    ]);
    assert_def(&rp, "main", "helper", "helper");
    assert_def(&rp, "main", "pick", "pick");
    assert_def(&rp, "main", "open", "util::open");
}
