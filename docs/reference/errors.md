<!-- GENERATED FILE - DO NOT EDIT. Generator: `errors` (scripts/docs_gen.sh, tools/docs_truth/). Checked by `cargo test --test all docs_truth`. -->

# Error and lint codes

Generated from `src/error_codes.rs`, `src/error_catalog.rs` and `src/linter/codes.rs`. Long-form text: `wj explain <CODE>`.

## WJ codes

| Code | Title | Maturity | Rust codes | Summary |
|---|---|---|---|---|
| `WJ0001` | Variable not found | Proven | E0425 | The compiler cannot find a variable with this name in the current scope |
| `WJ0002` | Function not found | Proven | E0425 | The compiler cannot find a function with this name |
| `WJ0003` | Type mismatch | Proven | E0308 | The compiler expected one type but found another |
| `WJ0004` | Cannot modify immutable variable | Proven | E0384, E0596 | Variables in Windjammer are immutable by default |
| `WJ0005` | Type not found | Proven | E0412 | The compiler cannot find a type with this name |
| `WJ0006` | Module not found | Proven | E0433 | The compiler cannot find a module with this name |
| `WJ0007` | Value was moved | Proven | E0382 | This value was moved to another location and can no longer be used here |
| `WJ0008` | Cannot borrow as mutable | Proven | E0502, E0503 | You're trying to borrow a value as mutable, but it's already borrowed as immutable, or vice versa |
| `WJ0009` | Missing field in struct | Proven | E0063 | When creating a struct, you must provide values for all fields |
| `WJ0010` | Pattern match not exhaustive | Proven | E0004 | Your match expression doesn't cover all possible cases |
| `WJ0051` | Local binding changed but not declared mut | HighConfidence |  | A local binding (`let`, a `for` loop variable) is immutable unless declared `mut` (ADR-0002) |
| `WJ0160` | Arena value escapes its arena | HighConfidence | E0597, E0505 | A value allocated in an arena (`Arena::alloc`, `Scratch::str`, `new_string`, `new_list`) is used where it would outlive the arena: returned from the function that declares the arena, stored in a variable, field or collection declared outside the arena's scope, used as the value of the block that declares the arena, or used after the arena's `reset()` |
| `WJ0161` | `std::arena` is unstable | Proven |  | Arenas (ADR-0025) are behind the compiler feature `unstable_arenas` |
| `WJ0173` | Untrusted data reaches a command, file path or query | HighConfidence |  | Data the program did not produce (file contents, standard input, an HTTP request, a database row) flows into a command, the path of a file write or SQL text without passing through a sanitizer (ADR-0009) |
| `WJ0190` | Task is never waited on | HighConfidence |  | Every task (`spawn`, `async`, or a call returning `Task<T>`) is waited on: inside a `scope { }`, which waits for it, or through `.wait()` (ADR-0004) |
| `WJ0191` | Removed concurrency syntax | Proven |  | `thread { }`, `ch <- v` and `<-ch` were removed by ADR-0004: write `spawn { }`, `ch.send(v)` and `ch.recv()`; `wj fix` rewrites them |
| `WJ0192` | Task changes a captured variable | HighConfidence |  | A task works on its own copy of the variables it reads; an assignment to one inside the task is refused (ADR-0004) |
| `WJ0193` | Value cannot move to another thread | HighConfidence |  | A `spawn` task captures a value bound to its thread (`Rc`, `RefCell`, `Cell`, `Weak`); use `async` or build the value inside the task (ADR-0004) |
| `WJ0194` | Name is not re-exported | HighConfidence | E0425, E0433 | A path or import names an item through a module that only gets it from one of its child modules; `pub mod child` re-exports nothing, a module re-exports a name only through an explicit `pub use` (ADR-0040) |
| `WJ0195` | Undefined shader function | HighConfidence |  | A WJSL shader calls a name that is not a WGSL builtin, a value constructor, a struct or a function declared with `fn` in the shader; reported at build time instead of failing later in the WGSL validator |
| `WJ0196` | Unexpected character in shader source | HighConfidence |  | A WJSL shader contains a character the lexer cannot tokenize, most often a line starting with `#` (WJSL has no `#` comments); it used to end the token stream silently and produce an empty WGSL file |
| `WJ0197` | WJSL import does not resolve | HighConfidence |  | A `.wjsl` import `use crate::module::item` names a module file that is not in the entry file's folder, an item the module does not declare, a name that is already declared or imported in the importing file, or uses a form the module system does not support yet (only `crate::` paths into the same folder) |
| `WJ0198` | WJSL item is private to its module | HighConfidence |  | A `.wjsl` file imports or calls a function, struct or const that its module does not declare `pub` |
| `WJ0199` | WJSL import cycle | HighConfidence |  | Two or more `.wjsl` modules import each other, directly or through a chain |
| `WJ0200` | WJSL module declares something only an entry file may | HighConfidence |  | A library module (a `.wjsl` file imported by another) declares a binding, a `var<...>` global or an entry point, or `pub` is used on something other than `fn`, `struct` or `const` |
| `WJ0201` | WJSL identifier contains a double underscore | HighConfidence |  | A `.wjsl` identifier contains `__` |
| `WJ0202` | Loop changes the collection it iterates | HighConfidence |  | A `for` loop over a collection changes that collection in its body (`push`, `pop`, `clear`, `remove`, `sort`, an assignment to `v` or `v[i]`, `&mut v`) |
| `WJ0203` | Implementation changes `self` in a method its trait declares `&self` | HighConfidence | E0594 | A trait method's declared receiver is the contract of every implementation (ADR-0043) |
| `WJ0208` | Loop changes a copy of an element | HighConfidence |  | A `for` loop over a variable, a field or an element walks copies of the elements (ADR-0049) and the body changes the loop variable; the change would be lost, so the loop is refused |
| `WJ0209` | Unsupported on this backend | HighConfidence |  | A Go or JavaScript build reached a construct the portable backend does not lower (an enumerable method on a set or map, `async`, `scope`, ...); the build stops and names it instead of writing code the target compiler rejects |
| `WJ0210` | `for` loop over a value that is not iterable | HighConfidence |  | A `for` loop runs over a value whose declared type has no iteration protocol: a number or a bool, a project struct or enum that implements no iterator, or a standard-library value type such as `Instant` |
| `WJ0211` | Parameter changed and also moved out | HighConfidence |  | An `edit` parameter is changed by the body and its value also leaves the body: it is returned, stored (a field, a list, an enum payload), captured by a closure or given to a function that keeps it |
| `WJ0212` | Function that changes its caller's variable used where the change would be lost | HighConfidence |  | An `edit` parameter is part of a function's type: `fn fill(edit v: Vec<int>)` has the type `fn(edit Vec<int>)`, and a closure that changes its parameter declares it `\|edit v: Vec<int>\|` |
| `WJ0214` | Method call two traits in scope both answer | HighConfidence | E0034 | Two traits in scope each provide the method, the receiver's type has no inherent method of that name, and the call is written `x.m()`: Rust's rule is that the call does not pick one (E0034), and neither do we |
| `WJ0218` | Parameter changed without `edit`, or a call's `edit` marker does not match | HighConfidence |  | A function changes its caller's variable only through a parameter declared `edit`, and every call says so at the argument: `fn bump(edit n: int)`, called `bump(edit a)` |
| `WJ0219` | Two `edit` arguments of one call reach the same place | HighConfidence |  | Inside a call, each `edit` parameter is the only name for its place, so two `edit` arguments of one call may not overlap: `f(edit a, edit a)`, `f(edit p, edit p.x)` and `f(edit v[i], edit v[j])` are refused |
| `WJ0220` | `&mut` written outside a call argument | HighConfidence |  | Windjammer source never takes a mutable reference: a place is changed by naming it, and a function changes it only through an `edit` argument |
| `WJ0223` | Method two imported packages both add to a type | HighConfidence |  | A method call `x.m()` on a type that two packages the calling module imports both extend with an `m` (an inherent `impl` a package adds to another package's type; compiled builds lower it to an extension trait), while the type's own package declares no `m` |

## Error catalog (translated rustc and intrinsic codes)

| Code | Title | Category | Severity |
|---|---|---|---|
| `E0308` | Type mismatch | Type Errors | error |
| `E0384` | Cannot modify immutable variable | Ownership Errors | error |
| `E0425` | Variable not found | Type Errors | error |
| `W0007` | Deprecated macro spelling (`println!`, `vec![]`, ...) | Style | warning |
| `W0008` | `{}`-style format string | Style | warning |

## Lint codes (W)

| Code | Name | Default level | Summary |
|---|---|---|---|
| `W0001` | explicit-ownership | error | explicit ownership annotation (`&`, `&mut`) on a parameter |
| `W0002` | explicit-unwrap | error | explicit `.unwrap()` / `.expect()` call |
| `W0003` | explicit-iter | error | explicit `.iter()` / `.iter_mut()` call |
| `W0004` | explicit-borrow | error | explicit borrow in a function call |
| `W0005` | explicit-clone | warning | explicit `.clone()` call |
| `W0006` | string-literal-to-string | error | string literal `.to_string()` is Rust leakage |
| `W0010` | non-canonical-string-type | error | `String`/`&str` spelled in source; Windjammer has one string type, `string` (emitted by the parser) |
