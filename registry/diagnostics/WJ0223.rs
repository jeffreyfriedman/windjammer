CodeInfo {
    code: "WJ0223",
    title: "Method two imported packages both add to a type",
    severity: Severity::Error,
    category: Category::Type,
    origin: Origin::FrontEnd,
    maturity: "high_confidence",
    rust_codes: &[],
    explanation: "A method call `x.m()` on a type that two packages the calling module imports both extend with an `m` (an inherent `impl` a package adds to another package's type; compiled builds lower it to an extension trait), while the type's own package declares no `m`. Neither engine picks one: `wj check`, `wj build` and the interpreter's loader stop on the call. The type's own inherent method always wins over every extension, and only the packages a module imports (`use pkg::..`) or belongs to take part; there is no qualified-call syntax that names a package's method, so import only the package whose method you mean in that module.",
    cause: "`g.f()` where the packages `one` and `two` both add `f` to `Graph` and the module imports both",
    fix: "Import only the package whose method you mean in the calling module (move the other import to another module), or rename one of the methods.",
    example_bad: "// two dependencies, `one` and `two`, each declare `impl Graph { pub fn f(self) -> int }` for `core::graph::Graph`\nuse core::graph::Graph\nuse one::optim\nuse two::optim as other\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}",
    example_good: "// two dependencies, `one` and `two`, each declare `impl Graph { pub fn f(self) -> int }` for `core::graph::Graph`\nuse core::graph::Graph\nuse two::optim\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.f()}\")\n}",
    // a single file is one package: the case needs three packages (`tests/promises/check/`, `tests/extension_method_resolution_test.rs`)
    front_end_checked: false,
}
