CodeInfo {
    code: "WJ0160",
    title: "Arena value escapes its arena",
    severity: Severity::Error,
    category: Category::Ownership,
    origin: Origin::FrontEnd,
    maturity: "high_confidence",
    rust_codes: &["E0597", "E0505"],
    explanation: "A value allocated in an arena (`Arena::alloc`, `Scratch::str`, `new_string`, `new_list`) is used where it would outlive the arena: returned from the function that declares the arena, stored in a variable, field or collection declared outside the arena's scope, used as the value of the block that declares the arena, or used after the arena's `reset()`.",
    cause: "Returning a scratch string or a handle of a local arena, pushing an arena value into a collection that outlives the arena, or reading a handle after `reset()`.",
    fix: "Copy the value out (`.to_string()`, `.to_vec()`) before the arena goes away, declare the arena in the caller and pass it in, or allocate again after `reset()` (use `try_get` for a handle that may be stale).",
    example_bad: "use std::arena::Scratch\n\nfn label() -> string {\n    let s = Scratch::new()\n    return s.str(\"x\")\n}\n\nfn main() {\n    println(label())\n}",
    example_good: "use std::arena::Scratch\n\nfn label() -> string {\n    let s = Scratch::new()\n    return s.str(\"x\").to_string()\n}\n\nfn main() {\n    println(label())\n}",
    // the check runs only in a compiler built with `unstable_arenas` (`tests/arena_capability_test.rs`)
    front_end_checked: false,
}
