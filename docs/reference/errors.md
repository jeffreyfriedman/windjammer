<!-- GENERATED FILE - DO NOT EDIT. Generator: `errors` (scripts/docs_gen.sh, tools/docs_truth/). Checked by `cargo test --test all docs_truth`. -->

# Error and lint codes

Generated from `registry/diagnostics/`, with the legacy tables `src/error_codes.rs`, `src/error_catalog.rs` and `src/linter/codes.rs`. Long-form text: `wj explain <CODE>`.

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
| `WJ0011` | Syntax error | Proven |  | The source does not follow Windjammer's grammar at the reported position |
| `WJ0012` | Invalid character | Proven |  | The source contains a character that is not part of Windjammer's lexical grammar |
| `WJ0013` | Wrong number of arguments | Proven | E0061 | A function is called with more or fewer arguments than it declares |
| `WJ0014` | No such field | Proven | E0609, E0560 | A field is read or initialized that the struct does not declare |
| `WJ0015` | No such method | HighConfidence | E0599 | A method is called on a value whose type has no method of that name |
| `WJ0016` | Conflicting borrows | HighConfidence | E0499, E0502, E0505, E0506, E0507 | A value is borrowed in a way that conflicts with another live borrow (two writers, or a reader and a writer) |
| `WJ0017` | Trait bound not satisfied | HighConfidence | E0277 | A type is used where a trait is required, but the type does not implement it |
| `WJ0018` | Missing trait item | HighConfidence | E0046, E0407 | An `impl` of a trait does not define every required method, or defines one the trait does not declare |
| `WJ0019` | Private item | HighConfidence | E0603, E0616 | An item or field is used outside the module where it is visible: called, imported with `use`, or re-exported with `pub use` |
| `WJ0020` | Operator cannot be applied to these types | HighConfidence | E0369, E0368, E0600, E0604, E0605, E0606 | A binary, unary or cast operator is used with operand types it does not support |
| `WJ0021` | Duplicate definition | Proven | E0428, E0201, E0124 | Two items (or two fields of one struct) share a name in the same scope |
| `WJ0022` | Value does not live long enough | Heuristic | E0106, E0597, E0515, E0716, E0373 | A reference outlives the value it points to, or a signature needs a lifetime it does not state |
| `WJ0023` | Forbidden Rust pattern | Proven |  | The source uses a Rust-specific construct that Windjammer deliberately does not have, such as an explicit `@derive(Copy)`, `@derive(Serialize)` or `@derive(Deserialize)` of a trait the compiler derives on its own |
| `WJ0024` | Effect violation | Proven |  | A function performs an effect (I/O, network, ...) that the project's declared capabilities do not allow |
| `WJ0025` | Tainted data reaches a sink | Proven |  | Data from an untrusted source flows into a sensitive sink without passing a sanitizer |
| `WJ0026` | Execution mode violation | Proven |  | A function is used in an execution mode (async, spawned, parallel) that its effects do not permit |
| `WJ0027` | Numeric type inference failed | HighConfidence |  | The compiler could not choose one numeric type for an expression (for example mixing `int` and `float` without a conversion) |
| `WJ0028` | Semantic analysis error | Heuristic |  | The ownership/type analysis rejected the program; the message carries the specific reason |
| `WJ0029` | Collected element type differs | HighConfidence |  | `collect()` builds a collection of the element type the iterator produces |
| `WJ0030` | No such enum variant | Proven |  | A path `Enum::Variant` names a variant the enum does not declare |
| `WJ0031` | Cannot dereference a plain value | HighConfidence | E0614 | The `*` operator was applied to a value that is not a reference |
| `WJ0032` | Type has no text form | HighConfidence |  | A value was printed or interpolated with `${..}` but its type has no `Display` implementation |
| `WJ0034` | Trait used as a plain type | HighConfidence | E0782 | A trait name was written where a type is required |
| `WJ0035` | Iterator cannot be indexed | HighConfidence | E0608 | An iterator produces its items one at a time; it has no positions to index |
| `WJ0036` | Unknown standard-library function | HighConfidence |  | A `std::` function was called that the standard library does not define (for example a stdin helper borrowed from another language) |
| `WJ0040` | Effect not granted | Proven |  | A function performs an effect (file, network, environment, process, FFI, or a user-defined effect) that the project's `[capabilities]` table does not grant |
| `WJ0041` | Resource outside the grant | Proven |  | The effect is granted, but not for this resource: a literal host, path, variable name or program lies outside the patterns in `[capabilities]` |
| `WJ0042` | Effect not declared | Proven |  | A function declares its effects with `@uses(...)` or `@pure` but performs an effect the declaration does not list |
| `WJ0043` | Policy violation | Proven |  | A `[policy]` rule in wj.toml is violated: a module performs an effect it is forbidden (`forbid.<module>`), or an effect is performed outside the modules allowed by `only_via` |
| `WJ0044` | Extern without declared effects | Proven |  | A call reaches an `extern fn` that declares no effects |
| `WJ0045` | Value cannot be journaled | HighConfidence |  | A `durable fn` journals the arguments it receives, the result of every step and the value it returns, so that after a crash it can continue without repeating finished work |
| `WJ0046` | Step mutates the durable body | Heuristic |  | A step passes a variable of the `durable fn` to a function that changes it |
| `WJ0047` | Durable body reads state it does not own | Heuristic |  | A `durable fn` must give the same answers when it is re-run from the start after a crash |
| `WJ0048` | Iteration order is not stable | Heuristic |  | Iterating a `HashMap` or `HashSet` visits entries in an unspecified order that can differ between runs and backends |
| `WJ0049` | Replay diverged | Proven |  | A run that replays recorded effects (`--replay LOG`, or a resumed `durable fn`) asked for something the log or journal does not contain at that position: a different call, an extra call, or fewer calls than were recorded |
| `WJ0050` | Not in the Rust crate's signature surface | Proven |  | A Rust crate dependency is used through its signature surface, `rust/<crate>.wji` next to `wj.toml` (ADR-0026): body-less `fn` declarations typed in Windjammer types |
| `WJ0051` | Local binding changed but not declared mut | HighConfidence |  | A local binding (`let`, a `for` loop variable) is immutable unless declared `mut` (ADR-0002) |
| `WJ0098` | Missing boundary signature (internal) | Heuristic |  | The compiler could not find the signature of a function in another module or crate, so it could not decide how to pass arguments |
| `WJ0099` | Unmapped Rust compiler error (internal) | Heuristic |  | The generated Rust failed to compile with an error that has no Windjammer translation yet |
| `WJ0160` | Arena value escapes its arena | HighConfidence | E0597, E0505 | A value allocated in an arena (`Arena::alloc`, `Scratch::str`, `new_string`, `new_list`) is used where it would outlive the arena: returned from the function that declares the arena, stored in a variable, field or collection declared outside the arena's scope, used as the value of the block that declares the arena, or used after the arena's `reset()` |
| `WJ0161` | `std::arena` is unstable | Proven |  | Arenas (ADR-0025) are behind the compiler feature `unstable_arenas` |
| `WJ0170` | Runtime panic | Proven |  | The program panicked while running: a failed `unwrap`/`expect`, an index out of bounds, a division by zero, an arithmetic overflow, an explicit `panic`, or a failed `assert`/`assert_eq` |
| `WJ0171` | main returned an error | Proven |  | `fn main() -> Result<..>` returned `Err(value)` |
| `WJ0172` | Runtime failure | Proven |  | A run stopped for a reason other than a panic: the interpreter refused a construct, a resource limit was exceeded, or a sink was called without its capability |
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
| `WJ0211` | Parameter changed and also moved out | HighConfidence |  | A parameter is changed by the body and its value also leaves the body: it is returned, stored (a field, a list, an enum payload), captured by a closure or given to a function that keeps it |
| `WJ0212` | Function that changes its parameter used as a value | HighConfidence |  | A function that changes a parameter (or its receiver) is used as a value: bound to a name, passed to a function, stored in a field, a list, a tuple, an `Option` or an enum payload, or returned; or a closure used as a value changes its own parameter, directly or by passing it on to a function that changes it |
| `WJ0214` | Method call two traits in scope both answer | HighConfidence | E0034 | Two traits in scope each provide the method, the receiver's type has no inherent method of that name, and the call is written `x.m()`: Rust's rule is that the call does not pick one (E0034), and neither do we |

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
| `W0007` | Macro spelling is deprecated | warning | Windjammer has no macros |
| `W0008` | `{}` format string is deprecated | warning | Format strings use interpolation: `"v = ${v}"`, not `{}` placeholders with trailing arguments (ADR-0014) |
| `W0009` | Redundant trailing return | warning | The last expression of a function body is its value (ADR-0015), so a trailing `return` is noise |
| `W0010` | non-canonical-string-type | error | `String`/`&str` spelled in source; Windjammer has one string type, `string` (emitted by the parser) |
| `W0011` | Owned parameter is never returned or stored | warning | A function takes ownership of a value it only reads, which forces callers to give it up |
| `W0012` | Redundant .as_str() | warning | Windjammer has one string type, so `.as_str()` converts nothing: every backend treats it as the identity |
| `W0013` | Mixed integer widths | warning | Explicit integer widths are never widened or narrowed silently (ADR-0015); an expression that mixes two declared widths needs a conversion |
| `W0014` | Rust crate call without a signature surface | warning | A call into a Rust crate dependency is checked against the crate's signature surface (ADR-0026): a hand-written `rust/<crate>.wji`, or one generated from the crate source into `.wj-cache/rust-surfaces/` |
| `W0015` | Generated Rust crate surface is stale | warning | A generated signature surface records the crate version it was generated from (`// crate: <name> <version>`) |
| `W0016` | Trait method does not declare its receiver | warning | A method's `self` is inferred from its body |
| `W0017` | Escaped dollar before braces | warning | In a string literal `$$` is an escaped `$` |
| `W0018` | Generated directory is older than its sources | warning | `wj check` leaves generated output directories (`gen/`, `build/`) out of the program it checks, so stale output never changes a diagnostic |
