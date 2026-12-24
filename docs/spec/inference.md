# Windjammer inference specification

Status: draft 1 (2026-10-11). Normative for ownership, mutability, clone and numeric-width inference.
Sources: ADR-0001 (the IR solver is the sole owner of decisions), ADR-0002 (local mutability is explicit),
ADR-0015 (one default numeric type), `src/ir/solver.rs`, `src/ir/constraint_gen.rs`, `src/analyzer/`.

How to read this document:

* Every rule has a stable ID. The IDs are the same ones `wj explain-ownership` prints and the same ones
  `src/ir/explain/rules.rs` lists (a test keeps the three in sync).
* **Status** says whether the compiler follows the rule today. `Conforms` was checked against emitted Rust;
  `Diverges (D-...)` means the implementation disagrees with the rule or with itself, and the repro is in
  [inference-divergences.md](inference-divergences.md); `Implementation-defined` means the behavior exists but no ADR
  decides it yet (it is documented here so it can be reviewed, not because it is endorsed).
* Examples are Windjammer source plus the signature the compiler emits, observed on this tree.

## 0. Model

A Windjammer program has value semantics: assigning or passing a value never lets the callee observe later
changes through another name, except through an explicit `&mut` parameter. The compiler picks the cheapest Rust
realization that preserves that meaning:

1. each **parameter** gets a mode: shared borrow `&T`, exclusive borrow `&mut T`, or owned `T`;
2. each **use of a value** is a copy (Copy types), a move (last use), or a clone (value used again later);
3. each **numeric value** gets a width.

The user writes none of these. Two surface controls exist: explicit `&T` / `&mut T` parameter annotations (a
*pin*, section 8) and explicit numeric annotations or literal suffixes.

Notation: modes are ordered `&` < `&mut` < `owned` (the lattice of OWN-LATTICE).

## 1. Parameter modes

### OWN-LATTICE
**Rule.** A parameter's mode is the join of the requirements every use places on it, in the order
`&` < `&mut` < `owned`. A use never lowers the requirement of another use.
**Why.** An owned requirement (the value is returned or stored) cannot be met by a borrow; a mutation cannot be met
by a shared borrow. Taking the maximum is the smallest mode that makes every use valid, and it is order-independent.
**Example.** `fn f(v: Vec<int>, w: Vec<int>) -> Vec<int> { println("${v.len()}"); w.push(1); v }`: `v` is read (`&`) and returned (`owned`), so
owned; `w` is changed, so `&mut`. A written parameter that is also moved out is refused (WJ0211, SPEC-OWN-004); every
other written number, `bool` or `char` is `&mut`.
**Status.** Conforms in `src/ir/solver.rs` (`Solver::process_constraint`, `OwnershipIs`), but see D-SOLVER-UNION:
constraints that arrive through a `TypeEquals` union are lost, and D-OWNERS-OWN: the final mode is decided by four
components, not by the join.

### OWN-READONLY
**Rule.** A non-Copy parameter that is only read (field reads, method calls that take `&self`, comparisons,
interpolation, `len()`, iteration that does not consume it) is `&T`.
**Why.** Borrowing is free and lets callers keep using the argument without a clone.
**Example.** `fn n(b: Bag) -> int { b.items.len() }` emits `fn n(b: &Bag)`.
**Status.** Diverges (D-OWN-FIELD-RETURN-COPY, D-OWN-OPTION-MATCH, D-CLOS-OVEROWN): a few read-only shapes are
emitted owned, which forces callers to clone.

### OWN-MUT-ASSIGN
**Rule.** Assigning to a parameter, to one of its fields, or to an element of it makes it `&mut T`.
**Why.** The caller must observe the mutation (value semantics for the caller's variable are preserved because the
caller passes `&mut` of its own binding).
**Example.** `fn bump(c: Cell) { c.n = c.n + 1 }` emits `fn bump(c: &mut Cell)`; the caller writes `bump(c)` and the
compiler emits `bump(&mut c)`.
**Status.** Conforms.

### OWN-MUT-RECEIVER
**Rule.** Calling a method whose receiver is `&mut self` on a parameter (or on a field path rooted at it) makes the
parameter `&mut T`. Whether the method mutates is itself inferred by SELF-MUT, so the rule is transitive over the call
graph and is iterated to a fixed point across functions.
**Example.** `fn add(b: Bag, s: string) { b.items.push(s) }` emits `b: &mut Bag, s: String`.
**Status.** Conforms for same-file callees; cross-file needs the converged registry (D-OWNERS-OWN, ratchet residue 4).

### OWN-WRITING-LOOP
**Rule.** Only `for p in mut v` (ADR-0049) iterates a collection mutably: it emits `for p in &mut v`, and a
parameter `v` (or the root of a place `v.items`) becomes `&mut T`. Nothing is inferred from the body. A by-value loop that changes its variable over a place is WJ0208; over an owned value
(`v.clone()`, a call, a range) it changes a copy. The former rule that inferred `&mut` iteration from writes in the
body is retired.
**Example.** `for row in mut grid { row[0] = 7 }` emits `for row in &mut grid { row[0] = 7; }`.
**Status.** Conforms.

### OWN-MUT-ANALYZER
Implementation seed: the analyzer's `mutated_parameters` set is replayed as a `&mut` constraint. Not a language
rule; it exists because the solver's own body walk is incomplete. Status: Diverges (D-OWNERS-OWN).

### OWN-RETURNED
**Rule.** A parameter that is returned, or a non-Copy value moved out of one of its fields and returned, is owned.
**Why.** The result is an owned value (RET-OWNED); producing it from a borrow would need a clone.
**Example.** `fn keep(v: Vec<int>) -> Vec<int> { v }` emits `fn keep(v: Vec<i64>)`.
**Status.** Conforms for whole-parameter returns. For `self` the implementation chooses differently, see SELF-GETTER.

### OWN-STORED
**Rule.** A parameter moved into a struct literal, enum payload, tuple, array, `Some(..)`, or a collection method that
stores its argument (`push`, `insert`), or used to initialize a mutable local (`let mut out = state`), is owned:
the local is the parameter's value, changed in place, so a borrow would need a copy inside.
**Example.** `fn wrap(b: Bag, t: string) -> Holder { Holder { bag: b, tag: t } }` emits both parameters owned.
A field assignment (`h.tag = n`) stores too: ADR-0051 D1 decides D-OWN-STORE-ASSIGN in favor of owned.
**Status.** Diverges in one shape (D-OWN-STORE-ASSIGN): storing through a field assignment, `h.tag = n`, demotes `n`
to `&str` and copies inside, while `push(n)` keeps `n` owned and moves.

### OWN-OPAQUE-RECEIVER
**Rule.** A by-value parameter whose declared type Windjammer has no declaration for (a type from a Rust crate: not a
std or runtime type, not a struct of this crate or of a dependency, not a type parameter), and that receives a method
no signature describes, keeps its declared owned mode: the method may consume it.
**Example.** `fn show(base: RailItem, on: bool) -> RailItem { base.active(on) }` emits `base: RailItem`, not
`base: &RailItem` (which `RailItem::active(self, ..)` rejects).
**Status.** Conforms.

### OWN-PUB-TEXT-UNUSED
**Rule.** A `string` parameter of a `pub` free function that the body never reads is owned: it is part of the module's
API, and the solver decides it, so callers in other files read the same formal the callee emits.
**Example.** `pub fn label(name: string) -> int { 3 }` emits `name: String`; a caller passes `"x".to_string()`.
**Status.** Draft (docs/design/ownership-decided-once.md, stage 1 class 1).

### OWN-TEXT-API-UNUSED
**Rule.** A `string` parameter that the body never reads, of a function or method (a split `impl` included) that returns
text, is owned. The solver decides it, so a caller generated before the callee's file reads the formal the callee emits.
**Example.** `impl World { pub fn get_variable(self, key: string) -> string { "" } }` emits `key: String`; a caller passes
an owned `String`.
**Status.** Conforms.

### OWN-MUT-PARAM-COPY
**Rule.** A parameter declared `mut` (`fn f(mut s: S)`) is owned: the callee changes its own copy and the caller's
value is unchanged (SPEC-OWN-008). The caller moves its value at its last use and passes a copy otherwise.
**Example.** `fn bump(mut s: S) { s.n += 1 }` emits `fn bump(mut s: S)`; `bump(s)` followed by a read of `s` emits
`bump(s.clone())`.
**Status.** Conforms.

### OWN-COPY-SEED
**Rule.** Parameters of Copy type (numbers, `bool`, `char`, structs and enums all of whose fields are Copy) are passed
by value unless the body mutates them (then `&mut`).
**Example.** `struct P { x: int, y: int }` is auto-derived Copy; `fn sum(p: P) -> int { p.x + p.y }` emits `p: P`.
**Status.** Conforms.

### OWN-READ-FIELD
**Rule.** A field projection that is only read borrows the root parameter (`&`), even for a non-Copy field, as long as
the value read is Copy or is cloned when stored (SELF-GETTER / CLONE-BORROWED-TO-OWNED).
**Status.** Conforms except D-OWN-FIELD-RETURN-COPY (a bare `i.qty` returned from a non-Copy parameter makes the
whole parameter owned).

### OWN-CALL-FORMAL
**Rule.** A parameter passed on, by name, to a callee inherits the callee's formal mode, with the same join.
`wrapper(b) { process(b) }` is `&` when `process` borrows. The rule is cyclic for mutual recursion; the fixed point
starts from `&` (least requirement) and only rises.
**Status.** Diverges: the constraint is generated (`emit_call_site_constraints`) but never reaches the parameter in
the solver (D-SOLVER-UNION). The effective behavior comes from the analyzer (`passthrough_inference.rs`).

### OWN-CONSUMING-METHOD
**Rule.** A consuming trait method (`into`, `try_into`, `into_iter`) called on a parameter whose declared type is one of
the function's own type parameters takes the parameter by value: `fn label<T: Into<string>>(t: T) -> string { t.into() }`
makes `t` owned.
**Status.** Conforms (C5 category 5). The analyzer still seeds generic parameters owned (`parameter_analysis.rs`
`is_generic_type_param`); that seed is on the deletion list.

### OWN-STR-REF
**Rule.** A read-only `string` parameter of a free function is emitted `&str`, not `&String`.
**Status.** Implementation-defined for visibility: an unused or interpolation-only `string` formal is `String` when the
function is `pub` and `&str` when private (D-OWN-PUB). This should be a rule about use, not about `pub`.

### OWN-PIN-REF, OWN-PIN-MUTREF
**Rule.** An explicit `&T` / `&mut T` annotation on a parameter fixes the mode as a lower bound: inference may not
choose a weaker mode, and if the body needs more (it returns or stores the parameter) the compiler must report an
error at the annotation, not silently change the mode.
**Why.** A pin is a statement about the public contract; changing it would break callers invisibly.
**Status.** Diverges (D-PIN-DOUBLE-REF, D-PIN-NOT-HONORED). See section 8 and ADR-0016.

### OWN-ANALYZER-SEED
Not a language rule. The analyzer's decision (`AnalyzedFunction::inferred_ownership`) is fed to the solver as a
constraint and re-applied after solving by `finalize_ir_param_ownership_from_analyzer` and six sibling passes.
It is listed so `wj explain-ownership` can name it. ADR-0001 requires it to disappear. Status: Diverges (D-OWNERS-OWN).

## 2. Receivers

### SELF-READ
**Rule.** A method that only reads `self` takes `&self`.
**Example.** `fn get(self) -> int { self.n }` emits `fn get(&self) -> i64`.
A `match self` on an enum that is not Copy, whose arms use only bindings of Copy payloads (by the enum's
declaration), reads too: `match self { Value::Float(v) => v, _ => 0.0 }` with a `Text(string)` variant emits `&self`;
the payload is copied out. An all-Copy enum keeps `self` by value (a Copy aggregate is an owned formal).
**Status.** Conforms for enums declared in the same file; a variant declared in another file still makes the
receiver owned when its binding is used.

### SELF-MUT
**Rule.** A method that assigns to a field of `self`, calls a `&mut self` method on `self` or on a field of it, or
mutates through a `self` field that is an `Option` scrutinee, takes `&mut self`.
**Status.** Conforms.

### SELF-CONSUME
**Rule.** A method that returns `self` (builder style) or moves it into a store takes `self` by value.
**Example.** `fn chain(self) -> Counter { self.bump(); self }` emits `fn chain(mut self)`.
**Status.** Conforms (the `mut` is inserted silently, see MUT-LOCAL-EXPLICIT / D-MUT-LOCAL).

### SELF-GETTER
**Rule.** A method that returns a non-Copy field of `self` takes `&self` and clones the field in the result.
**Why (documented in `parameter_analysis.rs`).** Callers keep using the object after calling a getter.
**Example.** `fn name_of(self) -> string { self.name }` emits `fn name_of(&self) -> String { self.name.clone() }`.
**Status.** Diverges from the parameter rule (D-SELF-VS-PARAM): the identical body on a *parameter*,
`fn name_of(b: Bag) -> string { b.name }`, makes the parameter owned and moves the field out. The two cases are
decided by `self_return_and_consumption.rs` and `parameter_analysis.rs` respectively. One rule must win; SELF-GETTER is
the better contract (no clone at the call site), so the parameter case should follow it.

## 3. Moves, copies, clones

### MOVE-COPY-TYPE
**Rule.** A value of Copy type is copied at every use. It is never moved and never cloned.
**Status.** Conforms.

### MOVE-LAST-USE
**Rule.** The last use of an owned non-Copy value moves it. No clone is emitted at the last use.
**Example.** `let b2 = consume(b)` with `b` unused afterwards emits `consume(b)`.
**Decided by.** The liveness fact `ir::liveness::last_moves` (per read, by node identity; parameters and plain
`let` bindings only; a read is not last inside a loop the binding outlives, inside a closure, or while a binding
initialized from it may still hold a borrow). The Rust backend hands the bindings that die in each statement to every reuse-clone
query (`codegen/rust/move_at_last_use.rs`), so no statement-index heuristic can re-add a clone there.
**Status.** Conforms for bare owned bindings (`tests/inference_corpus/move_at_last_use.wj`: `wrap(b, ..)`
after `push_bag(&mut b, ..)`, `self.touch(k)` after `self.order.push(k.clone())`). Mutation check: a
liveness that marks every read last is rejected by rustc (`mutation_always_move_liveness_is_rejected`).
Open (ADR-0051 D1.3): the arms of an `if`/`match` are separate paths, so a read in an earlier arm is that arm's
last use, but the fact counts only the textually last read and copies there; and a binding whose initializer reads
the value (`let s = if v.len() > 0 { f(v) } else { .. }`) is treated as a possible borrower of it.
Open: a clone of an element or field (`svo[0].clone()`) is a place clone, not a last-use decision
(CLONE-BORROWED-TO-OWNED); `explain` still reports it as D-CLONE-LASTUSE.

### CLONE-USE-AFTER-MOVE
**Rule.** If a non-Copy value is passed to an owned formal (or moved into a store) and is used again later, a clone is
inserted at the move, never at the later use.
**Example.** `take(it); use(it)` emits `take(it.clone()); use(it)`.
**Decided by.** The liveness fact `ir::liveness::read_after` (per statement: bindings read later, read in the next
iteration of a loop they outlive, or kept alive by a derived binding such as a capturing closure). The Rust backend's
reuse checks (`local_binding_reused_after_current_statement`, `param_has_later_owned_formal_pass`) read it instead of
scanning the current block's later statements (which missed uses after the enclosing block and mixed statement indices).
At a bare move of a plain binding (an argument the generated code passes by value, an owned `self` receiver,
`let t = s`), the Rust backend copies the value when liveness says it is read again: later in the same statement
(`ir::liveness::reread_in`), after the statement, or in the next loop iteration (`read_after`); never for a Copy
value or a value without `Clone` (`codegen/rust/move_at_last_use.rs::copy_if_read_again`). `wj check`'s WJ0007
reads the generated code, so it no longer reports these programs.
**Status.** Conforms (C6, 2026-11). D-CLONE-STRLIT is fixed by the same rule.

### CLONE-LOOP
**Rule.** A value moved inside a loop body whose binding is declared outside the loop is cloned at the move.
**Example.** `for k in 0..3 { take(it3) }` emits `take(it3.clone())`.
**Status.** Conforms.

### CLONE-BORROWED-TO-OWNED
**Rule.** Where an owned value is required and only a borrow is available (returning a non-Copy field of a borrowed
parameter or `self`; passing a borrowed parameter to an owned formal), the value is cloned (`.clone()`, or
`.to_string()` for text).
**Decided by (returned fields).** `ir::clone_facts`: the function's value (tail, trailing `if`/`match` tails, every
`return`) that is a field projection of a parameter or `self` is a candidate; after the solver, the candidates whose
root is borrowed (`IrFunction::clone_sites`) are cloned, and the Rust backend prints exactly those (a Copy field never).
**Decided by (element reads).** `ir::clone_facts::owned_element_reads`: an element read (`v[i]`, `self.items[i]`) that
is an assignment value, the function's value, a `return`, a struct-literal field or an array/tuple element is
cloned unless its type is known Copy (`IrFunction::element_reads`). Call arguments are left to the callee's formal and
`let` initializers to the local's ownership (a read-only binding borrows the element).
Other positions (let initializers and struct fields of non-element fields, owned call arguments) are still decided in
codegen.
**Status.** Conforms. Over-clones exist where the clone is applied and then borrowed again: `prefix + &self.name.clone()`
(D-CLONE-REDUNDANT).

### CLONE-ANALYZER
Implementation seed for the solver's `NeedsClone` constraint (analyzer `auto_clone` sites; the never-called
use counting `CLONE-MULTI-USE` was deleted in C6). The solver's
clone result is not consumed by any code (D-CLONE-OWNERS); clones come from `auto_clone.rs` and about two thousand
`.clone()` emission sites in codegen. These IDs exist so `explain` can show the constraint that *would* decide.

## 4. Returns

### RET-OWNED
**Rule.** A function's result is an owned value. Ownership of the result never depends on the body shape.
**Status.** Conforms.

### RET-NO-BORROW
**Rule.** A function does not return a reference into its parameters. Windjammer has no lifetime syntax; a value that
must outlive the call is cloned (CLONE-BORROWED-TO-OWNED).
**Status.** Conforms for inferred signatures. A pinned `&T` parameter returned as owned is emitted unchecked
(D-PIN-NOT-HONORED).

## 5. Closures

### CLOS-MOVE-CAPTURE
**Rule.** A closure that escapes the function (returned, stored, passed to a thread) captures by move every variable
it names. A let-bound closure that never leaves the function borrows its captures (no `move`).
**Example.** `fn f(v: Vec<int>) -> int { let g = |i: int| v[i]; g(0) }` emits `let g = |i: i64| v[i as usize]`.
**Status.** Implementation-defined (no ADR); the escape test is `codegen/rust/closure_escape.rs`. Still over-owns the
captured parameter (D-CLOS-OVEROWN): `v` above is inferred `Vec<i64>` although the non-escaping closure only reads it.
Captures come from the liveness layer (`ir::liveness::captures`); a closure whose captured non-Copy binding is read
after the closure's statement (`ir::liveness::read_after`) borrows instead of moving, because `move` would be E0382
(`self.order.retain(|x| *x != k); self.order.push(k)`).
Escape fact: a closure stays in its function only in a known `Fn`/`FnMut` slot of its callee; a `FnOnce` slot
(`thread::spawn`) or a callee whose closure parameter is unknown may keep it ('static), so it keeps `move` (a Copy
capture is copied).

### CLOS-MUT-CAPTURE
**Rule.** A closure that mutates a captured variable needs the variable and the closure binding to be mutable.
**Status.** Diverges (D-CLOS-MUT): the generated Rust has neither `mut v` nor `let mut f` (rustc E0596).

## 5b. Structural typing (provenance)

These rules are not inference decisions; they name the structural constraints the solver receives so that every
constraint carries a rule (`wj explain-ownership` never prints `UNTAGGED`).

### TY-UNIFY
Operands of a comparison or arithmetic operator, a binding and its value, an assignment target and its value, a
returned value and the return slot, the elements of an array or the alternatives of an or-pattern have one type.

### TY-BOOL
Conditions (`if`, `while`, match guards), comparison results and logical operands are `bool`.

### TY-CALL-RESULT
A call's value has the callee's declared return type (`.to_string()`-style conversions produce `string`).

### TY-ANALYZER-SEED
Implementation seed: a parameter type the analyzer inferred (`inferred_param_types`). Not a language rule.

### VAL-OWNED
Constructed values (struct, map literals) and function results are owned values.

### EFF-CALL
Calls to effectful runtime functions contribute their effects to the caller (effect solver, not ownership).

## 6. Struct fields

### FIELD-OWNED
**Rule.** Struct, enum and tuple fields own their values. Constructing one from a variable moves the variable (or
clones it if it is used again, CLONE-USE-AFTER-MOVE). There are no reference fields.
**Status.** Conforms.

## 7. Numeric widths and text

Widths are decided by the numeric solver in principle (WP 8). Today four components decide them
(D-NUM-OWNERS). The rules below are ADR-0015's.

### NUM-DECLARED
**Rule.** A declared type (`x: u8`, `-> i32`, a struct field type) is exact. It is never widened or narrowed. A type
written through a `type` alias is the alias's target in every position (SPEC-ITEM-006, ADR-0051 D3): with
`type Quat = (f32, f32, f32, f32)`, a `rotation: Quat` field initialized with `(0.0, 0.0, 0.0, 1.0)` emits four `f32`
literals. An alias path resolves by declaration in the scope it is written in. `units::Meters` is the alias that
`units` declares, and a bare `Meters` is its own module's alias or the one `use` imports.
**Status.** Conforms.

### NUM-FIELD-DECLARED
**Rule.** A read of a struct field has the field's declared type, in any module, including fields of structs
declared in another file of the project. A tuple variant's payloads are its fields: `Value::Int64(99)` passes an
`i64`, also when `Value` is declared in a dependency crate (its `metadata.json` lists the variant payload types).
**Status.** Conforms.

### NUM-LITERAL-SUFFIX
**Rule.** A literal suffix (`5u8`, `1.5f32`) is exact.
**Status.** Conforms.

### NUM-PROPAGATE
**Rule.** An unsuffixed literal, and every variable bound to it, takes the width its uses require: passing it to a
`u8` formal makes it `u8`; adding it to an `i32` makes it `i32`. All values connected by assignment, comparison or
arithmetic form one class with one width (`+=`, loop accumulators included).
**Example.** `let a = 5; takes_u8(a)` emits `let a = 5_u8`.
**Status.** Diverges in one shape (D-NUM-FOR-ACC): `let mut u = 0; for x in vec![1,2] { u = u + x }` emits `u: i64`
and `x: i32` (rustc E0277).

### NUM-DEFAULT-INT
**Rule (ADR-0015 section 1).** An integer class with no constraint is `int` (i64).
**Why.** One default removes width churn; i64 does not overflow on common literals.
**Status.** Diverges (D-NUM-DEFAULT): the unified solver hard-codes `i32` for every unsuffixed literal and the legacy
integer solver defaults to `i32`. `let big = 3000000000` emits `3000000000_i32` (a rustc deny-by-default error).

### NUM-DEFAULT-FLOAT
**Rule (ADR-0015 section 1).** A float class with no constraint is `float` (f64).
**Status.** Diverges (D-NUM-DEFAULT): the unified solver says `f64`, the legacy float solver emits `f32`
(`let a = 2.5` emits `2.5_f32`), so the two disagree with each other as well as with the ADR. An unsuffixed float
literal is a float class in the solver (like an integer literal): when a use fixes its width (an `f32` parameter,
field, payload or operand, a returned accumulator) the solver publishes that width and the backend prints it; a class
with no such use is still printed by the legacy float path.

### NUM-INDEX
**Rule (ADR-0015 section 1).** Indexing accepts `int` and `len()` returns `int`, converting through a checked
conversion. Explicit `usize` is only for FFI and layout.
**Status.** Diverges (D-NUM-OWNERS): the compiler currently emits `as usize` casts and `usize` locals, and a closure
body does not convert `len()` at all (D-NUM-CLOSURE-LEN).

### NUM-USIZE
**Rule (ADR-0028).** `len()`, `count()` and `capacity()` on a receiver with no user signature are index sources, and
the operand of `v[i]` (or a slice bound) is an index use. An integer class with no exact width that contains an index
source or use is `usize` (a solved width, published as a fact); with an exact width it keeps that width.
**Example.** `let mut i = 0; while i < v.len() { i = i + 1 }` emits `let mut i = 0_usize`.
**Status.** Solver models it; the Rust backend reads it where a fact exists (convergence C4).

### NUM-USE-WIDTH
**Rule.** Each read of a local has the width of the binding it names. A name bound twice with different widths (a
counter over a `len()`, later a counter passed to a `u32` parameter) is two classes; a fact keyed by the name cannot
describe both, so the solver publishes the width of every read by its source position (`IrFunction::use_widths`).
**Status.** Conforms for reads of `let` and pattern bindings; parameters keep their declared types (C4, wt/width-9).
Gates: `ir::numeric_facts::tests::rebound_counter_reads_carry_their_bindings_width` and the golden
`tests/inference_corpus/rebound_counter_widths.wj` (convergence gate 1).

### NUM-USIZE-TO-INT
**Rule (ADR-0028).** A `usize` value that enters a slot of another integer width is converted at that site: an index
source whose class resolved to `W` is emitted `(v.len() as W)`; a `usize` class pushed into a `Vec<W>` is converted at
the argument; an index of another width is converted where it indexes a sequence (`v[k as usize]` with `k: int`). The solver places these conversions (`IrFunction::usize_conversions`); the backend prints them.

### NUM-STD-SIG
**Rule (ADR-0029, option C stage C1).** A method of a Rust core type (`Vec`, `VecDeque`, `HashMap`, `BTreeMap`,
`HashSet`, `BTreeSet`, `Option`, `Result`, `String`, `JoinHandle`, every integer and float type) and the `std::thread`
function `spawn` have the signature declared in `std/rust_core.wji`,
instantiated for the receiver's static type (and a turbofish): `counts.get(k).unwrap_or(0)` on a `HashMap<string, int>`
is an `int`, `line.parse::<int>().unwrap_or(0)` is an `int`, `x.min(1.0)` on an `f32` takes an `f32`, `2.pow(10)` takes a `u32` exponent and `10.min(3)` is one class (a numeric method's `T` is the receiver's own type, also for a literal receiver). A `usize`
parameter is an index use and a `usize` result an index source (NUM-USIZE). An associated function of a core type
(`HashMap::new()`) and a std module function (`thread::spawn(..)`) have the surface's signature even where a `use`
brings a same-named std declaration into scope.
**Status.** Conforms for receivers whose static type is declared (parameters, annotated or typed initializers, fields).

### NUM-ELEMENT
**Rule (option C stage C2).** An element of a collection literal (`[a, b]`, `vec![a; n]`), of an indexed value (`v[i]`), of a
`for` loop, of a range and of an iterator has its container's element type: a `Vec<i32>` makes every element and every
literal in the element's class an `i32`; a collection no use types has `int` elements. A map literal's keys and values are
the map's key and value types. The repeat count of `[x; n]` is an index use (NUM-USIZE).
**Status.** Conforms (the solver relates a container to its parts; `ir/constraint_gen/structure.rs`).

### NUM-TUPLE
**Rule (option C stage C2).** Field `i` of a tuple literal or tuple pattern has field `i` of the tuple type it meets
(a formal, a declared local, a return type): `take((1, 2))` with `p: (i32, u8)` emits `(1_i32, 2_u8)`.
**Status.** Conforms.

### NUM-PAYLOAD
**Rule (option C stage C2).** The argument of `Some(x)` / `Ok(x)` and the binding of a `Some(x)` / `Ok(x)` pattern have the
option or result type's payload type; `Err(e)` the error type. `None` is a value of any option type.
**Status.** Conforms.

### NUM-CLOSURE
**Rule (option C stage C2).** A closure's parameters and result have the types of the function type it is used as: an
argument of `map`, `filter`, `fold` (`std/rust_core.wji`), of an enumerable method (`std/enumerable.wj`) or of a `fn(..)`
formal. `v.iter().map(|x| x * 2)` on a `Vec<i32>` emits `x * 2_i32`; a parameter whose type the surface fixes has that static
type inside the body (`text.split(" ").map(|s| s.len())`: `s` is text).
**Status.** Conforms for closures passed to the typed surface and to `fn(..)` formals.

### NUM-OPERATOR-IMPL
**Rule (option C stage C2).** `a op b` on a user type is the operator impl's method (`a * b` is `a.mul(b)`): the right
operand has the method's declared parameter type and the result its return type (`p * 0.5` with `impl Mul<f32>` emits
`0.5_f32`).
**Status.** Conforms for `+ - * / %` on a left operand whose static type is a user type.

### NUM-MIXED
**Rule (ADR-0015 section 2).** Mixed-width arithmetic requires an explicit conversion (`int(x)`, `float(x)`). The compiler
reports an error rather than inserting a cast.
**Status.** Not implemented: the compiler inserts implicit casts (`type_inference/int_implicit_casts.rs`). Accepted ADR,
unimplemented; sequenced with the numeric solver.

### NUM-CAST
**Rule.** `as T` fixes the width of its result to `T`; it does not constrain its operand.
**Status.** Conforms. (ADR-0015 section 2 replaces `as` with checked conversions; not implemented.)

### NUM-LITERAL
Non-numeric literal kinds (`bool`, `char`, `string`). Listed for provenance output only.

### NUM-CLASS
A value whose width is known (declared, suffixed, cast) is in the integer or float class of that width. Provenance
only: the class follows from the width.

### STR-OWNED
**Rule.** `string` is an owned, growable, UTF-8 string (`String`). It is never `&str` in a signature unless the
parameter is read-only and borrowed (OWN-STR-REF / STR-READONLY-REF).

### STR-LITERAL
**Rule.** A string literal is a `string` value. `let s = "a"` is a `String`; reusing `s` after a move follows
CLONE-USE-AFTER-MOVE. **Status.** Conforms (D-CLONE-STRLIT fixed in C6).

### STR-READONLY-REF
**Rule.** A read-only `string` parameter is borrowed as `&str`; callers may pass any string without cloning.
**Status.** Conforms (subject to D-OWN-PUB).

## 8. Local mutability and pins

### MUT-LOCAL-EXPLICIT
**Rule (ADR-0002, accepted).** A local binding is mutable only if declared `let mut`. Assigning to an immutable local
is a compile error with a `wj fix` suggestion that adds `mut`. Parameter and `self` *modes* stay inferred.
**Status.** Diverges (D-MUT-LOCAL): `let x = 1; x = 2` compiles and the compiler silently emits `let mut x`; so do
`mut self`, `mut v` for parameters, and `let mut` for a local mutated through a `&mut` call.

### Pins (OWN-PIN-REF, OWN-PIN-MUTREF)
There is exactly one pin mechanism today: `&T` / `&mut T` on a parameter and `&self` / `&mut self` on a receiver.
`owned` is not a keyword (ADR-0003 is Proposed). Clone and width have pins already (literal suffixes and declared
types; there is no way to forbid a clone). ADR-0016 proposes the extension.

## 9. Call sites

### CALL-BORROW
**Rule.** An argument for a `&T` formal is passed as `&x`; for a `&mut T` formal as `&mut x` (CALL-BORROW-MUT). The
caller never writes the borrow; the callee's formal decides.
**Status.** Conforms for same-file callees. Cross-file: the registry the call site reads can be one pass stale
(ratchet residue 4).

### CALL-BORROW-MUT
See CALL-BORROW.

### CALL-MOVE
**Rule.** An argument for an owned formal at the last use of the variable is passed bare.
**Status.** See MOVE-LAST-USE.

### CALL-CLONE
**Rule.** An argument for an owned formal when the variable is used afterwards (or in a loop) is `x.clone()`.
**Status.** See CLONE-USE-AFTER-MOVE and MOVE-LAST-USE.

## 10. What decides each rule today

| Decision | Intended owner (ADR-0001/WP) | Actual deciders |
|---|---|---|
| parameter mode | `ir::solver` | `analyzer::parameter_analysis` (+ `self_*`, `passthrough_inference`), seeded into the solver; seven IR post-passes; `codegen::function_generation_prepare::promote_*`; `generator::param_ownership_for_formal_demotion` merges analyzer and IR |
| clone | `ir::solver` (`NeedsClone`) | `auto_clone.rs`; ~2000 `.clone()` emission sites; the solver's result has no reader |
| integer width | `ir::numeric_solver` (WP 8) | unified solver default; `type_inference::int_inference`; `codegen::let_statement_generation`; `type_balancing` |
| float width | same | unified solver; `type_inference::float_inference` |
| local `mut` | the user (ADR-0002) | `codegen::let_statement_generation` (`auto_needs_mut`) |

Use `wj explain-ownership <file>` to see, per parameter, the analyzer, solver, IR and emitted modes side by side;
any row with differing columns is a place where the owners disagreed.
