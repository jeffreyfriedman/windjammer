/// Error Codes: Windjammer-specific error codes and explanations
///
/// This module defines Windjammer error codes (WJ0001, etc.) and provides
/// detailed explanations for each error.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How confident the compiler is in a diagnostic.
/// Agent-native tooling uses this to decide whether to trust, investigate, or ignore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GuaranteeMaturity {
    /// Proven correct by the constraint solver — no false positives.
    Proven,
    /// High-confidence heuristic — rare false positives.
    HighConfidence,
    /// Heuristic with known edge cases — may require human review.
    Heuristic,
    /// Best-effort hint — informational, may be wrong.
    Hint,
}

/// Windjammer error code
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WjErrorCode {
    /// Code (e.g., "WJ0001")
    pub code: String,
    /// Short title
    pub title: String,
    /// Detailed explanation
    pub explanation: String,
    /// Common causes
    pub causes: Vec<String>,
    /// Solutions
    pub solutions: Vec<String>,
    /// Example code
    pub example: Option<String>,
    /// Related Rust error codes
    pub rust_codes: Vec<String>,
    /// How confident the compiler is in this diagnostic.
    pub maturity: GuaranteeMaturity,
}

/// Error code registry
pub struct ErrorCodeRegistry {
    /// All Windjammer error codes, ordered by code so every listing and lookup is the same on every run
    codes: BTreeMap<String, WjErrorCode>,
}

impl ErrorCodeRegistry {
    /// Create a new error code registry with all Windjammer error codes
    pub fn new() -> Self {
        let mut registry = Self {
            codes: BTreeMap::new(),
        };
        registry.register_all_codes();
        registry
    }

    /// Register all Windjammer error codes
    fn register_all_codes(&mut self) {
        // WJ0001: Variable not found
        self.register(WjErrorCode {
            code: "WJ0001".to_string(),
            title: "Variable not found".to_string(),
            explanation: "The compiler cannot find a variable with this name in the current scope. This usually means the variable hasn't been declared yet, or it's out of scope.".to_string(),
            causes: vec![
                "Typo in the variable name".to_string(),
                "Variable not declared before use".to_string(),
                "Variable is out of scope (declared in a different block)".to_string(),
            ],
            solutions: vec![
                "Check the spelling of the variable name".to_string(),
                "Declare the variable before using it: let x = 42".to_string(),
                "Make sure the variable is in scope".to_string(),
            ],
            example: Some(r#"// Wrong:
println!("{}", total)  // 'total' not declared

// Correct:
let total = 100
println!("{}", total)"#.to_string()),
            rust_codes: vec!["E0425".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0002: Function not found
        self.register(WjErrorCode {
            code: "WJ0002".to_string(),
            title: "Function not found".to_string(),
            explanation: "The compiler cannot find a function with this name. This might be because the function hasn't been defined, or the module containing it hasn't been imported.".to_string(),
            causes: vec![
                "Typo in the function name".to_string(),
                "Function not defined".to_string(),
                "Module not imported".to_string(),
            ],
            solutions: vec![
                "Check the spelling of the function name".to_string(),
                "Define the function before calling it".to_string(),
                "Import the module: use std::collections::HashMap".to_string(),
            ],
            example: Some(r#"// Wrong:
proces_data(items)  // Typo: 'proces' instead of 'process'

// Correct:
process_data(items)"#.to_string()),
            rust_codes: vec!["E0425".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0003: Type mismatch
        self.register(WjErrorCode {
            code: "WJ0003".to_string(),
            title: "Type mismatch".to_string(),
            explanation: "The compiler expected one type but found another. In Windjammer, types must match exactly. You may need to convert between types explicitly.".to_string(),
            causes: vec![
                "Passing wrong type to function".to_string(),
                "Assigning wrong type to variable".to_string(),
                "Returning wrong type from function".to_string(),
            ],
            solutions: vec![
                "Use .parse() to convert string to number: \"42\".parse()".to_string(),
                "Use .to_string() to convert number to string: 42.to_string()".to_string(),
                "Check the function signature for expected types".to_string(),
            ],
            example: Some(r#"// Wrong:
let x: int = "42"  // String, not int

// Correct:
let x: int = "42".parse()  // Convert to int"#.to_string()),
            rust_codes: vec!["E0308".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0004: Immutable variable
        self.register(WjErrorCode {
            code: "WJ0004".to_string(),
            title: "Cannot modify immutable variable".to_string(),
            explanation: "Variables in Windjammer are immutable by default. To modify a variable, you must declare it as mutable using 'let mut'.".to_string(),
            causes: vec![
                "Trying to modify an immutable variable".to_string(),
                "Forgot 'mut' keyword".to_string(),
            ],
            solutions: vec![
                "Declare the variable as mutable: let mut x = 42".to_string(),
                "Create a new variable instead of modifying the existing one".to_string(),
            ],
            example: Some(r#"// Wrong:
let x = 10
x = 20  // Error: x is immutable

// Correct:
let mut x = 10
x = 20  // Works!"#.to_string()),
            rust_codes: vec!["E0384".to_string(), "E0596".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0005: Type not found
        self.register(WjErrorCode {
            code: "WJ0005".to_string(),
            title: "Type not found".to_string(),
            explanation: "The compiler cannot find a type with this name. This might be a typo, or the type might be defined in a module that hasn't been imported.".to_string(),
            causes: vec![
                "Typo in the type name".to_string(),
                "Type not defined".to_string(),
                "Module not imported".to_string(),
            ],
            solutions: vec![
                "Check the spelling of the type name".to_string(),
                "Define the type (struct, enum, etc.)".to_string(),
                "Import the module containing the type".to_string(),
            ],
            example: Some(r#"// Wrong:
let map: HashMapp<string, int> = ...  // Typo

// Correct:
let map: HashMap<string, int> = ..."#.to_string()),
            rust_codes: vec!["E0412".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0006: Module not found
        self.register(WjErrorCode {
            code: "WJ0006".to_string(),
            title: "Module not found".to_string(),
            explanation: "The compiler cannot find a module with this name. Check that the module exists and is in the correct location.".to_string(),
            causes: vec![
                "Typo in the module name".to_string(),
                "Module file doesn't exist".to_string(),
                "Module not in the correct directory".to_string(),
            ],
            solutions: vec![
                "Check the spelling of the module name".to_string(),
                "Create the module file".to_string(),
                "Check the module is in the correct location".to_string(),
            ],
            example: Some(r#"// Wrong:
use std::colections::HashMap  // Typo

// Correct:
use std::collections::HashMap"#.to_string()),
            rust_codes: vec!["E0433".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0007: Ownership error
        self.register(WjErrorCode {
            code: "WJ0007".to_string(),
            title: "Value was moved".to_string(),
            explanation: "This value was moved to another location and can no longer be used here. In Windjammer, most values can only be used once unless they implement Copy. However, the auto-clone system should handle most cases automatically.".to_string(),
            causes: vec![
                "Value passed to function that takes ownership".to_string(),
                "Value assigned to another variable".to_string(),
                "Auto-clone system couldn't insert clone automatically".to_string(),
            ],
            solutions: vec![
                "Use a reference (&) instead: process(&data)".to_string(),
                "Clone explicitly: process(data.clone())".to_string(),
                "Restructure code to avoid multiple uses".to_string(),
            ],
            example: Some(r#"// Usually handled automatically, but if not:
let data = vec![1, 2, 3]
process(data.clone())  // Explicit clone
println!("{}", data.len())"#.to_string()),
            rust_codes: vec!["E0382".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0008: Borrow error
        self.register(WjErrorCode {
            code: "WJ0008".to_string(),
            title: "Cannot borrow as mutable".to_string(),
            explanation: "You're trying to borrow a value as mutable, but it's already borrowed as immutable, or vice versa. Windjammer enforces Rust's borrowing rules to ensure memory safety.".to_string(),
            causes: vec![
                "Multiple mutable borrows".to_string(),
                "Mutable borrow while immutable borrow exists".to_string(),
            ],
            solutions: vec![
                "Ensure borrows don't overlap in scope".to_string(),
                "Use only one mutable borrow at a time".to_string(),
                "Restructure code to avoid conflicting borrows".to_string(),
            ],
            example: Some(r#"// Wrong:
let mut x = 5
let y = &x
let z = &mut x  // Error: already borrowed

// Correct:
let mut x = 5
let y = &x
// Use y first, then borrow mutably
let z = &mut x"#.to_string()),
            rust_codes: vec!["E0502".to_string(), "E0503".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0009: Missing field
        self.register(WjErrorCode {
            code: "WJ0009".to_string(),
            title: "Missing field in struct".to_string(),
            explanation: "When creating a struct, you must provide values for all fields."
                .to_string(),
            causes: vec![
                "Forgot to initialize a field".to_string(),
                "Typo in field name".to_string(),
            ],
            solutions: vec![
                "Add the missing field".to_string(),
                "Check field names match struct definition".to_string(),
            ],
            example: Some(
                r#"// Wrong:
let user = User {
    name: "Alice"
    // Missing 'age' field
}

// Correct:
let user = User {
    name: "Alice",
    age: 30
}"#
                .to_string(),
            ),
            rust_codes: vec!["E0063".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        // WJ0010: Pattern match not exhaustive
        self.register(WjErrorCode {
            code: "WJ0010".to_string(),
            title: "Pattern match not exhaustive".to_string(),
            explanation: "Your match expression doesn't cover all possible cases. Windjammer requires all patterns to be handled for safety.".to_string(),
            causes: vec![
                "Missing match arms".to_string(),
                "Forgot wildcard pattern".to_string(),
            ],
            solutions: vec![
                "Add missing match arms".to_string(),
                "Add a wildcard pattern: _ => ...".to_string(),
            ],
            example: Some(r#"// Wrong:
match value {
    Some(x) => println!("{}", x)
    // Missing None case
}

// Correct:
match value {
    Some(x) => println!("{}", x),
    None => println!("No value")
}"#.to_string()),
            rust_codes: vec!["E0004".to_string()],
            maturity: GuaranteeMaturity::Proven,
        });

        self.register_mutability_codes();
        self.register_arena_codes();
        self.register_concurrency_codes();
    }

    /// ADR-0025: `std::arena` (WJ0160, WJ0161).
    fn register_arena_codes(&mut self) {
        // WJ0160: arena value escapes its arena (ADR-0025, `std::arena`, unstable)
        self.register(WjErrorCode {
            code: "WJ0160".to_string(),
            title: "Arena value escapes its arena".to_string(),
            explanation: "A value allocated in an arena (`Arena::alloc`, `Scratch::str`, `new_string`, `new_list`) is used where it would outlive the arena: returned from the function that declares the arena, stored in a variable, field or collection declared outside the arena's scope, used as the value of the block that declares the arena, or used after the arena's `reset()`.".to_string(),
            causes: vec![
                "Returning a scratch string or a handle of a local arena".to_string(),
                "Pushing an arena value into a collection that outlives the arena".to_string(),
                "Reading a handle after `reset()`".to_string(),
            ],
            solutions: vec![
                "Copy the value out (`.to_string()`, `.to_vec()`) before the arena goes away".to_string(),
                "Declare the arena in the caller and pass it in".to_string(),
                "Allocate again after `reset()`, or use `try_get` for a handle that may be stale".to_string(),
            ],
            example: Some(r#"// Wrong:
fn label() -> string {
    let s = Scratch::new()
    return s.str("x")
}

// Correct:
fn label() -> string {
    let s = Scratch::new()
    return s.str("x").to_string()
}"#.to_string()),
            rust_codes: vec!["E0597".to_string(), "E0505".to_string()],
            maturity: GuaranteeMaturity::HighConfidence,
        });

        // WJ0161: `std::arena` is unstable
        self.register(WjErrorCode {
            code: "WJ0161".to_string(),
            title: "`std::arena` is unstable".to_string(),
            explanation: "Arenas (ADR-0025) are behind the compiler feature `unstable_arenas`.".to_string(),
            causes: vec!["`use std::arena` with a compiler built without `unstable_arenas`".to_string()],
            solutions: vec!["Build the compiler with `cargo build --features unstable_arenas`".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::Proven,
        });
    }

    /// ADR-0009: untrusted data reaching a command, a file path or SQL text (WJ0173).
    fn register_taint_codes(&mut self) {
        self.register(WjErrorCode {
            code: "WJ0173".to_string(),
            title: "Untrusted data reaches a command, file path or query".to_string(),
            explanation: "Data the program did not produce (file contents, standard input, an HTTP request, a database row) flows into a command, the path of a file write or SQL text without passing through a sanitizer (ADR-0009). The environment and the command line belong to the operator and are not sources. `wj check`, `wj build` and `wj run` stop on it.".to_string(),
            causes: vec![
                "A value read from a file, standard input or a request is interpolated into the command of `process::run`".to_string(),
                "Such a value names the file `fs::write` writes, or is concatenated into the SQL text of `query`/`execute`".to_string(),
            ],
            solutions: vec![
                "Pass the program and its arguments separately: `process::run_with_args(program, args)` uses no shell".to_string(),
                "Use SQL placeholders (`$1`, `?`) and pass the value in `params`; keep one path component with `path::file_name(..)`".to_string(),
                "Validate in a function documented `/// wj-taint: sanitizer`; a reviewed function may be documented `/// wj-taint: trusted(<reason>)`".to_string(),
            ],
            example: Some(r#"// Wrong:
let name = io::read_line().unwrap_or("")
process::run("echo ${name}")

// Correct:
process::run_with_args("echo", [name])"#.to_string()),
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
    }

    /// ADR-0004: structured concurrency (WJ0190) and the removed `thread { }` / `<-` forms (WJ0191).
    fn register_concurrency_codes(&mut self) {
        // WJ0190 / WJ0191: ADR-0004 structured concurrency and removed forms
        self.register(WjErrorCode {
            code: "WJ0190".to_string(),
            title: "Task is never waited on".to_string(),
            explanation: "Every task (`spawn`, `async`, or a call returning `Task<T>`) is waited on: inside a `scope { }`, which waits for it, or through `.wait()` (ADR-0004).".to_string(),
            causes: vec!["A `spawn` used as a statement outside a `scope { }`".to_string(), "A task bound to a name nothing uses".to_string()],
            solutions: vec!["Wrap the work in `scope { ... }`".to_string(), "Keep the task and call `.wait()`".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0191".to_string(),
            title: "Removed concurrency syntax".to_string(),
            explanation: "`thread { }`, `ch <- v` and `<-ch` were removed by ADR-0004: write `spawn { }`, `ch.send(v)` and `ch.recv()`; `wj fix` rewrites them.".to_string(),
            causes: vec!["Code written before ADR-0004".to_string()],
            solutions: vec!["Run `wj fix <path>`".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::Proven,
        });
        self.register(WjErrorCode {
            code: "WJ0192".to_string(),
            title: "Task changes a captured variable".to_string(),
            explanation: "A task works on its own copy of the variables it reads; an assignment to one inside the task is refused (ADR-0004).".to_string(),
            causes: vec!["`spawn { total += x }` with `total` a local of the enclosing code".to_string()],
            solutions: vec!["Return the value and read it with `t.wait()`, or send it on a channel".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0193".to_string(),
            title: "Value cannot move to another thread".to_string(),
            explanation: "A `spawn` task captures a value bound to its thread (`Rc`, `RefCell`, `Cell`, `Weak`); use `async` or build the value inside the task (ADR-0004).".to_string(),
            causes: vec!["`spawn { .. }` reading a local made with `Rc::new`".to_string()],
            solutions: vec!["Start the task with `async`".to_string(), "Build the value inside the task".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0194".to_string(),
            title: "Name is not re-exported".to_string(),
            explanation: "A path or import names an item through a module that only gets it from one of its child modules; `pub mod child` re-exports nothing, a module re-exports a name only through an explicit `pub use` (ADR-0040).".to_string(),
            causes: vec!["`adapters::serve` where `serve` is declared in `adapters::http` and `adapters` has no `pub use http::serve`".to_string()],
            solutions: vec!["Add `pub use http::serve` to the re-exporting module (`wj fix` does)".to_string(), "Name the item by its declaring module: `adapters::http::serve`".to_string()],
            example: None,
            rust_codes: vec!["E0425".to_string(), "E0433".to_string()],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0209".to_string(),
            title: "Unsupported on this backend".to_string(),
            explanation: "A Go or JavaScript build reached a construct the portable backend does not lower (an enumerable method on a set or map, `async`, `scope`, ...); the build stops and names it instead of writing code the target compiler rejects.".to_string(),
            causes: vec!["`s.max_by_key(|x| x * 2)` on a `HashSet` built with `--target go`".to_string()],
            solutions: vec!["Collect the set or map into a list first and call the method on the list".to_string(), "Build for the Rust target".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0195".to_string(),
            title: "Undefined shader function".to_string(),
            explanation: "A WJSL shader calls a name that is not a WGSL builtin, a value constructor, a struct or a function declared with `fn` in the shader; reported at build time instead of failing later in the WGSL validator.".to_string(),
            causes: vec!["A misspelled builtin such as `normalise`, or a helper that was never defined".to_string()],
            solutions: vec!["Correct the spelling (the diagnostic names the closest builtin or user function)".to_string(), "Define the function with `fn` or import the file that defines it".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0196".to_string(),
            title: "Unexpected character in shader source".to_string(),
            explanation: "A WJSL shader contains a character the lexer cannot tokenize, most often a line starting with `#` (WJSL has no `#` comments); it used to end the token stream silently and produce an empty WGSL file.".to_string(),
            causes: vec!["A `#` comment or directive, or a stray symbol".to_string()],
            solutions: vec!["Write comments with `//`".to_string(), "Remove the stray character, or use `use \"path\"` to include another shader file".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0197".to_string(),
            title: "WJSL import does not resolve".to_string(),
            explanation: "A `.wjsl` import `use crate::module::item` names a module file that is not in the entry file's folder, an item the module does not declare, a name that is already declared or imported in the importing file, or uses a form the module system does not support yet (only `crate::` paths into the same folder). The module is the file stem; `crate` is the entry file's folder (docs/design/wjsl-modules.md).".to_string(),
            causes: vec!["`use crate::brdf::fresnel` where `brdf.wjsl` is missing from the folder or declares no `fresnel`.".to_string()],
            solutions: vec!["Create the module file next to the entry file, fix the spelling, or import each name once; import two same-named items through their modules (`use crate::a`, then `a::name(..)`).".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0198".to_string(),
            title: "WJSL item is private to its module".to_string(),
            explanation: "A `.wjsl` file imports or calls a function, struct or const that its module does not declare `pub`. Items are private unless `pub`, as in Windjammer.".to_string(),
            causes: vec!["`use crate::brdf::pow5` where `fn pow5` in `brdf.wjsl` has no `pub`.".to_string()],
            solutions: vec!["Declare the item `pub` in its module; the message names the file and the exact declaration to change.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0199".to_string(),
            title: "WJSL import cycle".to_string(),
            explanation: "Two or more `.wjsl` modules import each other, directly or through a chain. WGSL has no recursion and a cycle never buys anything; the message lists the chain.".to_string(),
            causes: vec!["`a.wjsl` has `use crate::b::g` and `b.wjsl` has `use crate::a::f`.".to_string()],
            solutions: vec!["Move the shared items into a third module that both import.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0200".to_string(),
            title: "WJSL module declares something only an entry file may".to_string(),
            explanation: "A library module (a `.wjsl` file imported by another) declares a binding, a `var<...>` global or an entry point, or `pub` is used on something other than `fn`, `struct` or `const`. Library modules hold only functions, structs and consts so that they can run on the CPU as well; bindings and pipeline layout belong to the entry file.".to_string(),
            causes: vec!["`brdf.wjsl` declares `@group(0) @binding(0) uniform u: f32;` and another file imports from it.".to_string()],
            solutions: vec!["Move the binding or entry point to the entry file and pass the resource to the library function as a parameter.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0201".to_string(),
            title: "WJSL identifier contains a double underscore".to_string(),
            explanation: "A `.wjsl` identifier contains `__`. The double underscore is reserved for module-qualified emitted names such as `brdf__fresnel_schlick`, which keeps those names collision-free.".to_string(),
            causes: vec!["`fn bad__name()` in a `.wjsl` file.".to_string()],
            solutions: vec!["Rename the identifier without a double underscore.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0202".to_string(),
            title: "Loop changes the collection it iterates".to_string(),
            explanation: "A `for` loop over a collection changes that collection in its body (`push`, `pop`, `clear`, `remove`, `sort`, an assignment to `v` or `v[i]`, `&mut v`). `wj run` walks a snapshot and does not see the change; a compiled build keeps the collection borrowed for the whole loop and rustc rejects it.".to_string(),
            causes: vec!["`for n in names { names.push(n) }`".to_string()],
            solutions: vec!["Collect the changes in a second list (or the indexes to change) and apply them after the loop".to_string(), "Loop over `0..v.len()` and index `v` when the body has to change it".to_string(), "Write `for p in v.clone()` when the loop should see a snapshot".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0203".to_string(),
            title: "Implementation changes `self` in a method its trait declares `&self`".to_string(),
            explanation: "A trait method's declared receiver is the contract of every implementation (ADR-0043). The trait declares `&self` and an implementation of the method changes `self` (assigns a field or an element, calls a method that changes a field, lends a field for change) or writes `&mut self` itself. `wj run` would apply the change; a compiled build rejects it, because `self` is behind `&`. The receiver is never widened silently.".to_string(),
            causes: vec!["The trait declares `fn run(&self, ..)` and `impl Trait for T` changes `self` in `run`".to_string()],
            solutions: vec!["Declare `&mut self` on the trait's method when an implementation may change its value".to_string(), "Keep the changing state out of `self`: return the new value, or hold it where the caller owns it".to_string()],
            example: None,
            rust_codes: vec!["E0594".to_string()],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0208".to_string(),
            title: "Loop changes a copy of an element".to_string(),
            explanation: "A `for` loop over a variable, a field or an element walks copies of the elements (ADR-0049) and the body changes the loop variable; the change would be lost, so the loop is refused.".to_string(),
            causes: vec!["`for mut p in particles { p.x += p.vx }`".to_string()],
            solutions: vec!["Write `for p in mut particles` to change the elements in place".to_string(), "Write `for mut p in particles.clone()` when a scratch copy is intended".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0210".to_string(),
            title: "`for` loop over a value that is not iterable".to_string(),
            explanation: "A `for` loop runs over a value whose declared type has no iteration protocol: a number or a bool, a project struct or enum that implements no iterator, or a standard-library value type such as `Instant`. The compiled build rejects it and the interpreter has nothing to walk. The type is read from a declaration, never guessed from a name; lists, maps, sets, ranges, strings, iterators and values of unknown type are never reported.".to_string(),
            causes: vec!["`for t in started` where `started` is an `Instant`".to_string(), "`for i in n` where `n` is an `int`".to_string()],
            solutions: vec!["Loop over a list, a map, a set, a range or an iterator: `for i in 0..n` repeats a body `n` times".to_string(), "To wait on a clock, use a `while` loop that compares `elapsed()`".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0211".to_string(),
            title: "Parameter changed and also moved out".to_string(),
            explanation: "An `edit` parameter is changed by the body and its value also leaves the body: it is returned, stored (a field, a list, an enum payload), captured by a closure or given to a function that keeps it. An `edit` parameter is the caller's variable (SPEC-OWN-004), so its value cannot also be taken away. Passing it to a function that only reads it, or on as `edit`, is allowed, and so is an expression computed from it (`n * 2`). The suggested rewrite adds `let mut s = s` as the first statement and drops `edit` from the parameter and its calls: the function then works on a local copy, and the caller's variable stays as it was. It is suggested, not applied by `wj fix`, because the caller's variable would stop changing; `wj fix` applies it only to a parameter written without `edit`. To change the caller's variable as well, keep `edit` and give away a copy (`s.clone()`).".to_string(),
            causes: vec!["`s.push_str(\"!\")` and then `s` as the result, where `s` is an `edit` parameter".to_string()],
            solutions: vec!["Drop `edit` and make `let mut s = s` the first statement of the body to work on a local copy (suggested, not applied by `wj fix`)".to_string(), "Return nothing and let the change reach the caller's variable".to_string(), "Keep `edit` and return a copy (`s.clone()`)".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0212".to_string(),
            title: "Function that changes its caller's variable used where the change would be lost".to_string(),
            explanation: "An `edit` parameter is part of a function's type: `fn fill(edit v: Vec<int>)` has the type `fn(edit Vec<int>)`, and a closure that changes its parameter declares it `|edit v: Vec<int>|`. Such a function or closure is a value only where the type it is given says `edit` at that place (a parameter `f: fn(edit Vec<int>)`, a local holding it), and every call through the value says `edit` too (`f(edit a)`, WJ0218). Given anywhere else (a `fn(Vec<int>)` formal, a field, a list, a core method such as `map` or `for_each`), the call through the value would hand it a copy and the change would be lost; a method that changes its receiver is never such a value. Declare the formal `fn(edit T)`, call the function directly, or make it return the new value. To change each item of a list, loop over it with `for x in mut v`.".to_string(),
            causes: vec!["`v.for_each(fill)` where `fn fill(edit w: Vec<int>)`: `for_each` hands `fill` copies, so no change would reach the list.".to_string()],
            solutions: vec!["Declare the formal that takes the function `fn(edit T)` and call it as `f(edit a)`".to_string(), "Call the function directly with the caller's variable, or make it return the new value".to_string(), "Change each item of a list with `for x in mut v`".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0218".to_string(),
            title: "Parameter changed without `edit`, or a call's `edit` marker does not match".to_string(),
            explanation: "A function changes its caller's variable only through a parameter declared `edit`, and every call says so at the argument: `fn bump(edit n: int)`, called `bump(edit a)`. A parameter declared without `edit` is read-only: the body may not assign it, assign its fields or elements, call a method that changes it, or pass it on as `edit`. A call must mark exactly the arguments whose parameters are `edit`, and `edit` must mark a place (a variable, a field or an element; for `Q::up(q)` the receiver counts as the first argument). The old spellings `&mut a`, `x: &mut T` and `mut x: T` are refused with the rewrite. To change a private copy, start the body with `let mut n = n`.".to_string(),
            causes: vec!["`fn bump(n: int) { n += 1 }`: `n` is not declared `edit`, so the caller could not tell that `bump(a)` changes `a`.".to_string()],
            solutions: vec!["Declare the parameter `edit n: T` and mark every call `f(edit a)`".to_string(), "Start the body with `let mut n = n` to change a private copy".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0219".to_string(),
            title: "Two `edit` arguments of one call reach the same place".to_string(),
            explanation: "Inside a call, each `edit` parameter is the only name for its place, so two `edit` arguments of one call may not overlap: `f(edit a, edit a)`, `f(edit p, edit p.x)` and `f(edit v[i], edit v[j])` are refused. The receiver of a method is a place too, so it may not overlap an `edit` argument either: `b.take_from(edit b)` and `self.grow(edit self.n)` are refused. Two literal indices of one list (`edit v[0], edit v[1]`) are distinct places and are allowed.".to_string(),
            causes: vec!["`swap(edit a, edit a)`: the callee would change one place through two names, which compiled code cannot do.".to_string()],
            solutions: vec!["Pass each place once; for two elements of one list use literal indices, `v.swap(i, j)`, or a copy (`let mut b = ..`, then `edit b`).".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0220".to_string(),
            title: "`&mut` written outside a call argument".to_string(),
            explanation: "Windjammer source never takes a mutable reference: a place is changed by naming it, and a function changes it only through an `edit` argument. `let r = &mut x` and `r = &mut y` are refused; `wj fix` drops a `let r = &mut x` whose target is a variable or field path and names `x` wherever `r` or `*r` was used.".to_string(),
            causes: vec!["`let r = &mut z` followed by `*r += 1`: the change goes to `z`, written under a second name.".to_string()],
            solutions: vec!["Write `z += 1` (the place itself); to let a function change it, pass `edit z`.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0214".to_string(),
            title: "Method call two traits in scope both answer".to_string(),
            explanation: "Two traits in scope each provide the method, the receiver's type has no inherent method of that name, and the call is written `x.m()`: Rust's rule is that the call does not pick one (E0034), and neither do we. Call the trait you mean, `Trait::m(x)`; the interpreter refuses the same call at run time. When only one of the traits is in scope the call is fine.".to_string(),
            causes: vec!["`t.id()` where `T` implements both `a::Port` and `b::Port` and both are imported".to_string()],
            solutions: vec!["Write `a::Port::id(t)` (or `Port::id(t)` under the import you mean), or leave the trait you do not need out of scope.".to_string()],
            example: None,
            rust_codes: vec!["E0034".to_string()],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register(WjErrorCode {
            code: "WJ0223".to_string(),
            title: "Method two imported packages both add to a type".to_string(),
            explanation: "A method call `x.m()` on a type that two packages the calling module imports both extend with an `m` (an inherent `impl` a package adds to another package's type; compiled builds lower it to an extension trait), while the type's own package declares no `m`. Neither engine picks one: `wj check`, `wj build` and the interpreter's loader stop on the call. The type's own inherent method always wins over every extension, and only the packages a module imports (`use pkg::..`) or belongs to take part; there is no qualified-call syntax that names a package's method, so import only the package whose method you mean in that module.".to_string(),
            causes: vec!["`g.f()` where the packages `one` and `two` both add `f` to `Graph` and the module imports both".to_string()],
            solutions: vec!["Import only the package whose method you mean in the calling module (move the other import to another module), or rename one of the methods.".to_string()],
            example: None,
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
    }

    /// ADR-0002: explicit `let mut` (WJ0051).
    fn register_mutability_codes(&mut self) {
        // WJ0051: local binding changed without `mut` (ADR-0002)
        self.register(WjErrorCode {
            code: "WJ0051".to_string(),
            title: "Local binding changed but not declared mut".to_string(),
            explanation: "A local binding (`let`, a `for` loop variable) is immutable unless declared `mut` (ADR-0002). The program assigns to it, assigns to a field or element of it, calls a method that changes it, or passes it to a function that changes it. `wj fix` adds the `mut`.".to_string(),
            causes: vec![
                "`let x = ..` followed by `x = ..`, `x += ..` or `x.field = ..`".to_string(),
                "Calling a method that changes the value (`push`, `insert`, a method that changes `self`)".to_string(),
            ],
            solutions: vec![
                "Declare the binding `let mut x` (`let (mut a, b)`, `for mut x in`)".to_string(),
                "Run `wj fix <path>` to insert every missing `mut`".to_string(),
            ],
            example: Some(r#"// Wrong:
let items = Vec::new()
items.push(1)

// Correct:
let mut items = Vec::new()
items.push(1)"#.to_string()),
            rust_codes: vec![],
            maturity: GuaranteeMaturity::HighConfidence,
        });
        self.register_taint_codes();
    }

    /// Register an error code
    fn register(&mut self, code: WjErrorCode) {
        self.codes.insert(code.code.clone(), code);
    }

    /// Get an error code by code string
    pub fn get(&self, code: &str) -> Option<&WjErrorCode> {
        self.codes.get(code)
    }

    /// Get all error codes
    pub fn all_codes(&self) -> Vec<&WjErrorCode> {
        self.codes.values().collect()
    }

    /// Every Windjammer code that lists `rust_code` among its related Rust codes, lowest code number first.
    pub fn rust_code_candidates(&self, rust_code: &str) -> Vec<&WjErrorCode> {
        let mut found: Vec<&WjErrorCode> =
            self.codes.values().filter(|wj_code| wj_code.rust_codes.iter().any(|r| r == rust_code)).collect();
        found.sort_by_key(|wj_code| (Self::code_number(&wj_code.code), wj_code.code.clone()));
        found
    }

    /// Map a Rust error code to its primary Windjammer code.
    ///
    /// Several Windjammer codes may list the same Rust code (`E0425` is related to WJ0001, WJ0002 and
    /// WJ0194). The primary one is the candidate with the lowest code number: the general code for the
    /// Rust error is registered first, and later codes that list it are narrower diagnostics the
    /// Windjammer checker reports itself. The choice never depends on registration or hash order.
    pub fn map_rust_code(&self, rust_code: &str) -> Option<&WjErrorCode> {
        self.rust_code_candidates(rust_code).into_iter().next()
    }

    /// The number in a `WJ0194`-style code (`u32::MAX` when it has none, so such a code sorts last).
    fn code_number(code: &str) -> u32 {
        let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
        digits.parse().unwrap_or(u32::MAX)
    }

    /// Format error explanation for display
    pub fn format_explanation(&self, code: &str) -> String {
        use colored::*;

        if let Some(error) = self.get(code) {
            let mut output = String::new();

            output.push_str(&format!(
                "\n{} {}\n",
                error.code.red().bold(),
                error.title.bold()
            ));
            output.push_str(&format!("{}\n\n", "=".repeat(60)));

            output.push_str(&format!("{}\n", "Explanation:".yellow().bold()));
            output.push_str(&format!("{}\n\n", error.explanation));

            if !error.causes.is_empty() {
                output.push_str(&format!("{}\n", "Common Causes:".yellow().bold()));
                for (i, cause) in error.causes.iter().enumerate() {
                    output.push_str(&format!("  {}. {}\n", i + 1, cause));
                }
                output.push('\n');
            }

            if !error.solutions.is_empty() {
                output.push_str(&format!("{}\n", "Solutions:".green().bold()));
                for (i, solution) in error.solutions.iter().enumerate() {
                    output.push_str(&format!("  {}. {}\n", i + 1, solution));
                }
                output.push('\n');
            }

            if let Some(ref example) = error.example {
                output.push_str(&format!("{}\n", "Example:".cyan().bold()));
                output.push_str(&format!("{}\n\n", example));
            }

            if !error.rust_codes.is_empty() {
                output.push_str(&format!("{}\n", "Related Rust Errors:".dimmed()));
                output.push_str(&format!("  {}\n", error.rust_codes.join(", ").dimmed()));
            }

            output
        } else {
            format!("Error code {} not found", code)
        }
    }
}

impl Default for ErrorCodeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Get the global error code registry
pub fn get_registry() -> &'static ErrorCodeRegistry {
    use std::sync::OnceLock;
    static REGISTRY: OnceLock<ErrorCodeRegistry> = OnceLock::new();
    REGISTRY.get_or_init(ErrorCodeRegistry::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_creation() {
        let registry = ErrorCodeRegistry::new();
        assert!(!registry.codes.is_empty());
        assert!(registry.get("WJ0001").is_some());
    }

    #[test]
    fn test_get_error_code() {
        let registry = ErrorCodeRegistry::new();
        let code = registry.get("WJ0001").unwrap();
        assert_eq!(code.code, "WJ0001");
        assert_eq!(code.title, "Variable not found");
    }

    #[test]
    fn test_map_rust_code() {
        let registry = ErrorCodeRegistry::new();
        let wj_code = registry.map_rust_code("E0425").unwrap();
        assert_eq!(wj_code.code, "WJ0001");
        assert_eq!(registry.map_rust_code("E0433").unwrap().code, "WJ0006");
        assert!(registry.map_rust_code("E9999").is_none());
    }

    /// A Rust code related to several Windjammer codes maps to the lowest-numbered one, on every run.
    /// Each `ErrorCodeRegistry::new()` would get its own hash seed under a hash map, so building many
    /// registries exercises many iteration orders.
    #[test]
    fn rust_code_with_several_candidates_maps_to_its_primary_code() {
        let reference = ErrorCodeRegistry::new();
        let mut rust_codes: Vec<String> =
            reference.codes.values().flat_map(|c| c.rust_codes.iter().cloned()).collect();
        rust_codes.sort();
        rust_codes.dedup();
        let mut collisions = Vec::new();
        for rust in &rust_codes {
            let mut candidates: Vec<String> = reference
                .codes
                .values()
                .filter(|c| c.rust_codes.contains(rust))
                .map(|c| c.code.clone())
                .collect();
            candidates.sort_by_key(|c| c[2..].parse::<u32>().expect("WJ code number"));
            let primary = candidates[0].clone();
            for _ in 0..64 {
                let registry = ErrorCodeRegistry::new();
                assert_eq!(registry.map_rust_code(rust).unwrap().code, primary, "{rust}: candidates {candidates:?}");
                let listed: Vec<String> =
                    registry.rust_code_candidates(rust).iter().map(|c| c.code.clone()).collect();
                assert_eq!(listed, candidates, "{rust}");
            }
            if candidates.len() > 1 {
                collisions.push(format!("{rust}->{primary} of {}", candidates.join("/")));
            }
        }
        // The collisions are pinned: a new one must be looked at before it is accepted.
        assert_eq!(collisions, ["E0425->WJ0001 of WJ0001/WJ0002/WJ0194", "E0433->WJ0006 of WJ0006/WJ0194"]);
    }

    #[test]
    fn all_codes_are_listed_in_code_order() {
        let registry = ErrorCodeRegistry::new();
        let codes: Vec<&str> = registry.all_codes().iter().map(|c| c.code.as_str()).collect();
        let mut sorted = codes.clone();
        sorted.sort();
        assert_eq!(codes, sorted);
    }

    #[test]
    fn test_format_explanation() {
        let registry = ErrorCodeRegistry::new();
        let explanation = registry.format_explanation("WJ0001");
        assert!(explanation.contains("WJ0001"));
        assert!(explanation.contains("Variable not found"));
    }

    #[test]
    fn test_all_codes() {
        let registry = ErrorCodeRegistry::new();
        let codes = registry.all_codes();
        assert!(codes.len() >= 10);
    }
}
