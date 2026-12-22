CodeInfo {
    code: "WJ0161",
    title: "`std::arena` is unstable",
    severity: Severity::Error,
    category: Category::Module,
    origin: Origin::FrontEnd,
    maturity: "proven",
    rust_codes: &[],
    explanation: "Arenas (ADR-0025) are behind the compiler feature `unstable_arenas`, and this compiler was built without it.",
    cause: "`use std::arena` with a compiler built without `unstable_arenas`.",
    fix: "Build the compiler with `cargo build --features unstable_arenas`, or keep the values in ordinary strings and lists.",
    example_bad: "use std::arena::Scratch\n\nfn main() {\n    let s = Scratch::new()\n    println(s.str(\"x\"))\n}",
    example_good: "fn main() {\n    let s = \"x\"\n    println(s)\n}",
    // `wj check` prints this inside a WJ0023 or WJ0028 diagnostic, so no diagnostic carries the code itself
    front_end_checked: false,
}
