---
status: proposal
last_verified: 576b46cbe602
---
# UI reactivity in the language: `@handle`, child blocks, `component` forms (R1-R3)

> **Proposal: not implemented.** This page designs the three compiler features the owner made top priority on 2026-12-09, when
> accepting UI ADR-0002 (reactivity) and UI ADR-0006 (authoring), the windjammer-ui repository's ADRs, which are numbered separately from this repository's. The requirement rows are R1, R2 and R3 in
> section 7 of the windjammer-ui repository's VISION_2026 document. Nothing here is built yet. Every `wj` fence on this page shows future syntax.

## 0. Summary

| Feature | What a user writes | What every engine sees after lowering |
|---|---|---|
| R1 `@handle` | `@handle struct State<T> { id: u32, gen: u32 }` | a type the solver must treat as Copy (a pin), whatever its type parameters; closures capture it by copy |
| R2 child blocks | `Column(gap: 8) { Text("a"); for t in todos key t.id { Row(t) } }` | `Column(8, Children::of([Child::one(..), Child::keyed(..)]))`, an ordinary call |
| R3 forms | `component C() { state n = 0; derived d = n * 2; watch { .. }; view { .. } }` | a function whose body creates `std::reactive` cells and returns the view's children; `n += 1` is `n.set(n.peek() + 1)` |

Three rules shape all of this:

1. **One lowering, shared.** Each form becomes ordinary calls, closures and std types in one pass. The walker, the resolved
   tier, the JIT and the Rust backend (and so wasm) all consume that same output. No engine re-decides anything
   ([ADR-0017](../adr/0017-semantic-ir-for-all-backends.md), [ADR-0030](../adr/0030-interpreter-rejects-what-rustc-rejects.md)).
2. **Decisions come from declarations and typed ids.** Whether a trailing block is a closure or a child list depends on
   the declared parameter type. Whether a name is a cell depends on the form that declared it. Whether a method call
   writes depends on the callee's published receiver mode. Nothing matches a name string
   (`tests/heuristic_surface_test.rs`, [ownership-decided-once.md](ownership-decided-once.md)).
3. **The solver stays the single ownership writer** ([ADR-0001](../adr/0001-ownership-truth.md)). The lowering never
   emits `&`, `.clone()` or `move`. `@handle` is a constraint fed to the solver, never a second decision path (the shape
   of [ADR-0016](../adr/0016-ownership-pins.md) pins).

## 1. What is true today (probed with the installed `wj 0.50.0` development build; the exact build commit was not recorded)

| Probe | Result | Consequence for this design |
|---|---|---|
| `@handle struct H { id: int }` | accepted, ignored by the interpreter (SPEC-ATTR-001: unknown attributes pass through, so the compiled build gives them to rustc) | `@handle` must be registered in `src/decorator_registry.rs` as a `DecoratorKind`. A misspelling such as `@handel` must not pass silently. See step R1-0. |
| `@derive(Clone, Copy)` | WJ0023: Copy is inferred from field types | `@handle` is not `@derive(Copy)`. Section 2.1 explains why it has to exist anyway. |
| two closures capture a Copy struct | both engines: `4 5 3` | R1's capture rule changes nothing for plain Copy values. It matters for generic handles and for the interpreter's by-reference captures (R12). |
| `let push = \|\| { v.push(2) }; push()` | interpreter prints `2`; compiled refuses with WJ0008 (`push` needs `let mut`) | This is an existing ADR-0030 divergence. It is reported to R12, not fixed here. Cell writes avoid it, because they go through a Copy handle and the closure stays `Fn` (section 4.4). |
| `\|\| n += 1` | parse error WJ0011 (an assignment is not an expression) | Stays an error (Q7, decided): the samples write `on_click: \|\| { count += 1 }`. One block form, no assignment-bodied closure. |
| `fn col(gap: int = 4, kids: Vec<int>)` | parse error: a required parameter may not follow a defaulted one | `Column(gap: 8) { .. }` needs the children parameter last. This amends ADR-0018 feature 3 (section 3.2). |
| named argument to a callee in another file | parse error at the label | A UI library lives in another package. R2 depends on cross-module signatures (convergence C3, DefId). This is the critical-path dependency (section 6). |
| `twice(3) { x -> x + 1 }` | `8` (ADR-0018 feature 4) | Trailing blocks exist as closures. R2 adds a second meaning, chosen by the declaration. |
| `let ys = for x in xs { x }` | parse error | `for` as an expression is new, and only inside child blocks (Q8, decided: no list expressions outside them; lists elsewhere stay `.map` / `.filter`, ADR-0044). |
| `state`, `derived`, `watch`, `resource`, `component` at the start of a statement and followed by a name, in the `.wj` files under the workspace root | no occurrences | Contextual keywords inside a `component` body break no existing source. |
| `@effect("x")` (ADR-0021 user effect claim), `@component` struct decorator (`src/component_analyzer.rs`, `generate_component_impl`) | both exist | Naming collision, resolved by Q5: the reactive block is `watch { }`, so "effect" keeps one meaning (capabilities). The old `@component` path is deleted by one-way (R3-9). |

## 2. R1: `@handle` types

### 2.1 Why an attribute, when Copy is inferred

WJ0023 forbids `@derive(Copy)` because Copy is inferred from the fields. `@handle` is still needed, for three reasons
inference cannot cover:

- **Type parameters.** `State<T>` holds `{ id, gen }` and never stores a `T`. If Copy is inferred from the fields, a
  derived Copy gets the bound `T: Copy`, so `State<List<Todo>>` would not be Copy. A handle is Copy for every `T`.
- **A contract, not an accident.** [ADR-0049](../adr/0049-for-loop-writes-and-copies.md) and the `edit` exclusivity
  rules both note that whether a type is Copy "is inferred and can change". A handle whose Copy-ness disappears when
  someone adds a `string` field would silently turn every capture into a move. `@handle` turns that edit into a compile error.
- **Capture semantics.** Closures capture handles by copy, never by move and never by reference, on every engine (R12).

This follows ADR-0021's surface rule: "keywords change execution; attributes make claims". `@handle` claims that the
type is a small identity value, and the compiler checks the claim.

### 2.2 Syntax and grammar

```
item-attr  := '@handle'                        // no arguments
applies to := struct-decl | extern-type-decl   // extern type: an opaque host handle (R9)
```

```wj
@handle
pub struct State<T> {
    id: u32,
    gen: u32,
}
```

### 2.3 Typing and ownership rules

- **H1.** Every field must be a scalar (`int`, sized integers, `float`, `bool`, `char`) or another `@handle` type.
  Anything else is WJ0400. This includes `string`, lists, maps, closures, `Shared<T>` and option-of-non-handle.
- **H2.** A type parameter of a `@handle` struct may not appear in a field. It is a *marker parameter*. The Rust
  backend emits `PhantomData<fn() -> T>`, which is Send and Sync and imposes no variance trap. Using `T` in a field is WJ0401.
- **H3.** A `@handle` type may not define `drop`, and may not be declared on an enum in v1. Either is WJ0401.
- **H4.** The solver treats the type as Copy for every instantiation. This is a pin: a constraint seeded once in
  `src/ir/constraint_gen.rs` from `DecoratorKind::Handle` (a typed id), and reported by `wj explain-ownership` as rule
  `OWN-HANDLE`. No other pass consults the attribute.
- **H5.** Closure capture: a closure that names a `@handle` binding captures a copy at creation. The solver records the
  capture as `ByCopy`. Captures of other types keep whatever mode the solver picks. **Planned:** no per-capture mode record
  exists today. The solver's only capture fact is `liveness::captures` in `src/ir`, a set of names. Step R1-2 adds the
  mode record (`ByCopy` or borrow, per captured name) to the solver output, and codegen reads it.
- **H6.** A `let mut` handle binding that a closure has captured may not be assigned afterwards in the same scope
  (WJ0402). The interpreter captures by reference today (R12), and this rule makes that difference unobservable
  without asking the interpreter to snapshot values. Assigning before the capture is fine.
- **H7.** `extern type` with `@handle`: the declaration is a trusted claim (ADR-0021 section 11). The Rust backend emits a
  compile-time check (`const _: fn() = || { fn c<T: Copy>() {} c::<X>(); };`) so that a host type which is not Copy
  fails at the boundary with a mapped diagnostic, instead of deep inside user code.

### 2.4 Lowering

| Engine | Lowering |
|---|---|
| Rust | `#[derive(Debug)]` plus hand-written `impl<T> Clone for S<T> { fn clone(&self) -> Self { *self } }` and `impl<T> Copy for S<T> {}`, with no bounds on `T`; `PhantomData` field for marker parameters; equality and hash on the id fields only, without bounds on `T`. A closure with any `ByCopy` capture is emitted as `move`, preceded by a binding prelude for the captures the solver chose to borrow (`{ let label = &label; move \|\| .. }`). The prelude is printed from the solver's capture list, never decided in codegen. That capture list is **planned**, built in step R1-2 (see H5). |
| Interpreter (walker, resolved, JIT) | A handle is an ordinary struct value, already a value. Nothing changes at run time. H6 is a check rule, so `wj check` refuses the only program shape where by-reference and by-copy capture would differ. |
| Go/JS | Out of tier for UI forms (ADR-0007 is Proposed). A `@handle` struct is a value struct; Go copies it, and JS freezes it. The capture rule holds trivially there because handles are never reassigned after capture (H6). |

### 2.5 Diagnostics

| Code | Kind | Message (shape) | Fix |
|---|---|---|---|
| WJ0400 | error | `@handle` type `S` has field `f: string`, which is not a handle or a scalar | store the data in the runtime and keep an id here |
| WJ0401 | error | type parameter `T` of `@handle` type `S` is used in field `f` / `@handle` on an enum or a type with `drop` | keep `T` as a marker only |
| WJ0402 | error | handle `h` is captured by the closure at L:C and assigned afterwards | bind a new name for the new handle |

### 2.6 Interactions with explicit `mut` and `edit`

- **ADR-0002.** Unchanged. A handle binding that is reassigned needs `let mut`, like any local. Copying a handle needs no `mut`.
- **`edit`.** The `edit` guide is the `language-guide` page `edit-parameters` on branch `lang/edit-marker-2`. It is not on
  `next/v0.50.0` yet, so this page names its headings in plain text, and they become links when that branch lands.
  `fn f(edit h: State<int>)` is legal and rare: it rebinds the caller's handle variable (guide heading "The rule").
  Writing *through* a handle is not a write to the parameter. It is a write to the runtime cell, so it is outside what
  `edit` guarantees, by design. Exclusivity (guide heading "One place, one name", WJ0219) needs no handle rule, because
  handles are scalars for that check: Copy, read-only and legal next to a marked place.

### 2.7 Test plan

Pass on both engines (identical `// expect:` output). The passing programs go into the conformance corpus described in
`docs/backends/CONFORMANCE.md` and run with `cargo test --release --test backend_conformance_test` (the Rust, Go and JS backends
against the independent oracles) and `cargo test --release --test interpreter_engine_parity_test` (walker and resolved
tier on every corpus program):
`handle_generic_copy` (a `State<List<int>>` is used after being passed by value twice), `handle_two_closures_capture`,
`handle_captured_then_shadowed` (shadowing with `let h = ..` is legal), `handle_in_list_and_map_key`,
`handle_extern_copy` (R9 host handle).

Must fail (same code from `wj check`, `wj run` and `wj build`; cases in `tests/diagnostics/cases`, gate P2, not in the run-output corpus): `handle_string_field` WJ0400, `handle_vec_field`
WJ0400, `handle_t_in_field` WJ0401, `handle_enum` WJ0401, `handle_with_drop` WJ0401, `handle_reassigned_after_capture`
WJ0402, `handle_misspelled_attribute` (`@handel`, the new unknown-attribute error from R1-0).

Mutation check (gate-must-fail): with the `OWN-HANDLE` seed removed, `handle_generic_copy` must fail compiled with a
mapped E0382, and must still pass interpreted. That second half is the reason for H6.

## 3. R2: child blocks, named arguments, `for` / `if` / `match` as child lists

### 3.1 Syntax and grammar

```
call            := callee '(' args ')' [ trailing-block ]     // existing (ADR-0018 #4); `{` on the same line
trailing-block  := '{' [ params '->' ] block-body '}'          // existing closure form
                 | '{' child-item* '}'                        // child block: chosen by the parameter it binds (3.2)
child-item      := expression                                 // contributes one child, or a spread of Children<T>
                 | 'let' pattern [ ':' type ] '=' expression   // local for the following siblings
                 | child-for | child-if | child-match
child-for       := 'for' pattern 'in' expression 'key' expression '{' child-item* '}'
child-if        := 'if' expression '{' child-item* '}' [ 'else' ( child-if | '{' child-item* '}' ) ]
child-match     := 'match' expression '{' ( pattern [ guard ] '=>' ( expression | '{' child-item* '}' ) ','? )* '}'
```

`key` is contextual. It is recognized only between a `for` header's iterable and its `{`, and only inside a child block.
Today `for x in xs key k {` is a parse error, so the form breaks no existing source.

```wj
Column(gap: 8) {
    Heading("Todos")
    for todo in todos key todo.id {
        Row { Checkbox(checked: todo.done); Text(todo.text) }
    }
    if remaining == 0 { Text("All done") } else { Text("${remaining} left") }
}
```

Named arguments are ADR-0018 feature 3, unchanged: positional first, then named in any order, defaults evaluated at
the call site.

### 3.2 Typing rules

- **C1. The declaration decides.** A trailing block binds the last positional parameter not bound by name (ADR-0018 #4).
  If that parameter's declared type is a function type, the block is a closure, as today. If it is `std::tree::Children<T>`,
  identified by its typed std id and not by its name, the block is a child block. Any other type is WJ0419.
- **C2. Defaults (amends ADR-0018 #3).** One final parameter of function type or `Children<T>` may follow defaulted
  parameters. It can be supplied only by a trailing block or by name. Today such a declaration is a parse error, so the
  amendment breaks nothing.
- **C3.** Every expression item must have type `T`, or `Children<T>` (a spread, for a component that forwards its own
  children). An item of type `()` is WJ0416 ("a child block holds children; move the side effect into a `watch` or a handler").
- **C4.** `break`, `continue`, `return` and `?` inside a child block are WJ0422. The block is not a function body.
- **C5.** `for` in a child block requires `key` (WJ0417; Q3). The key type must implement equality and hashing.
  Duplicate keys at run time are run-time error WJ0421 on every engine, with the same message (ADR-0042).
- **C6.** `if` without `else` contributes zero or one group. `match` must be exhaustive, as everywhere.
- **C7.** `key` outside a child block is WJ0418. Passing both a trailing child block and `children:` by name is WJ0420
  (the generic "bound twice" error of ADR-0018 #3, specialized).

Ownership: items are ordinary expressions inside closures (3.3). The solver types the closure captures. A `for`
pattern binds each element by reference (`&T`), as `filter` does (ADR-0018 #1). An item that needs an owned element gets
a clone inserted by the solver, never by the lowering.

### 3.3 Lowering (one shared pass)

`std::tree::Children<T>` is a std type, so the compiler needs no UI library names:

```wj
pub enum Child<T> {
    One(T),
    Many(Children<T>),
    When(fn() -> int, List<fn() -> Children<T>>),    // the selector returns the branch index
    Keyed(fn() -> List<Key>, fn(Key) -> Children<T>),
}
pub struct Children<T> { items: List<Child<T>> }
impl<T> Children<T> { pub fn flatten(self) -> List<T> }  // eager evaluation for non-reactive users
```

| Source | Lowered |
|---|---|
| expression `e` of type `T` | `Child::One(e)` |
| expression `e` of type `Children<T>` | `Child::Many(e)` |
| `let p = e` then siblings | a block: `{ let p = e; [siblings...] }` spliced into the list |
| `if c { A } else { B }` | `Child::When(\|\| if c { 0 } else { 1 }, [\|\| Children::of([A..]), \|\| Children::of([B..])])` |
| `match s { P1 => A, P2 => { B; C } }` | `Child::When` whose selector matches `s`; each arm closure re-matches `s` to bind its pattern |
| `for x in xs key k { .. }` | `Child::Keyed` built from `\|\| xs` and a key function `\|x\| k`, with a per-key builder |

The `fn` types above hold capturing closures: the thunks always capture (`c`, `xs`, `s`). A Rust `fn` pointer cannot capture,
so the Rust backend must not lower these fields to `fn() -> ..`. It emits boxed callables, `Box<dyn Fn() -> int>`,
`Box<dyn Fn() -> Children<T>>` and `Box<dyn Fn(Key) -> Children<T>>`, and step R2-1 owns that emission. The interpreter
needs no box.

Thunks, rather than evaluated values, are what let the reactive runtime re-run a condition or an iterable inside a
tracked scope (section 4). A non-reactive user calls `flatten()` and sees the plain list. The selector and builder
closures are ordinary closures, so `@handle` captures (R1) apply unchanged.

Interpreter and compiled consume the same lowered AST. **Today the parser lowers trailing blocks and named arguments
itself** (ADR-0018 #3 and #4), so it already decides the closure form without the callee's signature. Step R2-2 moves
that decision out of the parser: the parser parses a trailing block once, as a block, and the choice between closure and
child block (C1) is made in the semantic pass that has the callee's signature, so the parser stays signature-free.

### 3.4 Diagnostics

| Code | Kind | Message |
|---|---|---|
| WJ0416 | error | child block item has type `X`, expected `T` or `Children<T>` (parameter `children` of `Column`) |
| WJ0417 | error | `for` in a child block needs `key <expr>` so that each row keeps its identity |
| WJ0418 | error | `key` is only meaningful on a `for` inside a child block |
| WJ0419 | error | trailing block binds parameter `p: X`, which is neither a function type nor `Children<T>` |
| WJ0420 | error | `children` given twice: by name and by trailing block |
| WJ0421 | run-time | duplicate key `k` in keyed children at L:C |
| WJ0422 | error | `return` / `break` / `continue` / `?` inside a child block |

### 3.5 Interactions with explicit `mut` and `edit`

- A `let` inside a child block follows ADR-0002. `let mut` there is legal but useless, since siblings are built once; a
  later lint may flag it. No new rule.
- `for x in mut xs key ..` inside a child block (the writing loop of [ADR-0049](../adr/0049-for-loop-writes-and-copies.md)) is WJ0422-family (a child block never writes). Children are built
  from reads only.
- `edit` arguments in child items (`Row(edit a)`) follow the `edit` rules. Inside the thunks the place must be a
  capture, so an `edit` argument to a call that outlives the statement must be refused. **Planned:** the `edit` guide does not
  state that rule yet, so R2-2 asks the `edit` work to add it (with its own WJ02xx code), and until then a child item
  that captures an `edit` place is not accepted.

### 3.6 Test plan

Pass on both engines: `child_block_static` (flatten gives a list of strings), `child_block_if_else_match`,
`child_block_keyed_for` (flatten order equals source order), `child_block_spread`, `child_block_let_scoping`,
`trailing_closure_unchanged` (ADR-0018 #4 programs keep their output), `named_args_cross_module_children` (after C3),
`children_param_after_defaults`.

Must fail: `child_item_unit` WJ0416, `child_for_no_key` WJ0417, `key_outside_child_block` WJ0418,
`trailing_block_wrong_param_type` WJ0419, `children_twice` WJ0420, `child_return` WJ0422,
`duplicate_key_runtime` WJ0421 (same message and exit status interpreted and compiled), and
`required_after_default_not_fn` (a plain `Vec<int>` after a default stays a parse error).

## 4. R3: `component`, `state`, `derived`, `watch`, `resource`, `view`

### 4.1 Syntax and grammar

```
component-decl := [ 'pub' ] 'component' Name '(' params ')' '{' component-member* view-decl component-member* '}'
component-member := 'state' name [ ':' type ] '=' expression
                  | 'derived' name [ ':' type ] '=' expression
                  | 'watch' block
                  | 'resource' name [ ':' type ] '=' expression        // gated on R8, see 4.6
                  | 'let' ...                                          // ordinary setup locals
                  | fn-decl                                            // a handler: closure over the cells
view-decl      := 'view' '{' child-item* '}'                           // a child block (R2)
param          := name ':' type [ '=' default ] | 'state' name ':' type   // `state` parameter marker, 4.3
argument       := ... | 'state' name                                     // `state` argument marker
```

`component` is contextual at item level (`component` followed by a capitalized name and `(`). The others are contextual
inside a component body only, with the `bound`, `spawn`, `scope` and `select` precedent (`KeywordClass::Soft`). Exactly one
`view` per component (WJ0404). The five forms outside a component body are WJ0403.

```wj
component Counter(start: int = 0) {
    state count = start
    derived double = count * 2
    watch { log("count is ${count}") }
    fn reset() { count = 0 }
    view {
        Text("Clicked ${count} times (${double})")
        Button("+", on_click: || { count += 1 })
        Button("Reset", on_click: reset)
    }
}
```

### 4.2 Cells: the binding rule

A *cell binding* is a name declared by `state`, `derived` or `resource`, or a `state` parameter. The rule is decided by
the declaring form, which is the binding's DefId kind, never by its name or its type's name.

| Use of cell `x` | Meaning | Lowered |
|---|---|---|
| `x` in any expression position | read (tracked if a tracked scope is active at run time) | `x.read()`, a guard that borrows from the runtime; the solver adds `.clone()` when an owned value is needed |
| `x = e` (`state` only) | write | `x.set(e)` |
| `x op= e` (`state` only) | write | `x.set(x.peek() op e)`; the read inside the write is untracked, so a `watch` that increments a cell does not subscribe to it |
| `x.f = e`, `x[i] = e`, `x[i].f op= e` | write through a place rooted at `x` | `x.update(\|edit v\| v.f = e)`; index and value expressions are evaluated first, in the evaluation order this page specifies (index and value expressions first, then the update; the `edit` guide does not state an order yet) |
| `x.m(args)`, where `m`'s published receiver is `&mut self` | write | `x.update(\|edit v\| v.m(args))` |
| `x.m(args)`, where `m`'s receiver is `&self` or owned | read | `x.read().m(args)` |
| `for e in mut x { .. }` | one write | `x.update(\|edit v\| for e in mut v { .. })` |
| captured by a closure | the handle is captured (R1: by copy); reads and writes happen when the closure runs | unchanged |
| `f(state x)` | pass the cell itself to a `state` parameter | the handle |
| `x.get()`, `x.set(..)`, `x.update(..)`, `x.peek()` spelled by the user | not available: one way | WJ0407 with fix "write `x` / `x = ..`" |

The receiver mode comes from the callee's **published signature**: the solver's fixed point, read once, the same table
the `edit` check reads for path calls (guide heading "Methods and `self`": whether a method changes `self` is inferred from its body). It is not re-inferred in the lowering. If the callee
is in the same solver component as the component function, so its receiver is not settled before the lowering needs
it, the result is WJ0424 ("declare the receiver of `m`"). This is the owner's Q2 decision (2026-12-09): the callee's published receiver mode decides update versus read.

`std::reactive` (new, section 4.5) declares `State<T>`, `Memo<T>` and `Resource<T>`, all `@handle`. They are the only
types the lowering targets, by typed std id.

### 4.3 Passing cells to helper functions: the `state` marker

To keep one spelling (`count += 1`) in helpers as well as in components, a helper declares a cell parameter with the
same word that declares a cell, and the call repeats it. This mirrors `edit`:

```wj
fn bump(state c: int, by: int) { c += by }      // c is a cell of int
bump(state count, 2)                             // the call shows that count's cell is shared
```

- A missing or unexpected marker is WJ0410, the same policy as `edit` (a missing or an unexpected marker is WJ0218, guide heading "The rule").
- `state` may only follow a cell binding (`state` or another `state` parameter). Passing a `derived` cell or a
  `resource` as `state` is WJ0405.
- A function with a `state` parameter may be called from anywhere, so a write through it outside a batch flushes at
  once (4.5).

### 4.4 Lowering of the forms

```wj
// component Counter(start: int = 0) { .. } lowers to (shown in source syntax):
pub fn Counter(start: int = 0) -> Mounted<Children<V>> {
    reactive::mount(COUNTER_META, || {
        let count = State::new(start)
        let double = Memo::new(|| count.read() * 2)
        Watch::new(|| { log("count is ${count.read()}") })
        let reset = || { count.set(0) }
        Children::of([ /* view items, lowered as in 3.3 and 4.4.1 */ ])
    })
}
```

- A component is a function. Its name keeps the declared capitalization, and the Rust backend adds
  `#[allow(non_snake_case)]`. It returns `std::reactive::Mounted<Children<V>>`, where `V` is the element type inferred
  from the `view` items. `Mounted` owns the reactive scope, and dropping it disposes every cell and watch created inside.
- A component-level `fn` is a closure that captures the handles by copy (R1). Handlers are `Fn`, not `FnMut`, because a
  cell write mutates the runtime, not a capture. That is why the WJ0008 divergence of section 1 does not arise for cells.
- A component-level `let mut` written inside any closure is WJ0423 ("a plain variable is not reactive; declare it `state`").
  This is the React local-variable trap, refused statically.
- `COUNTER_META` is the *dependency metadata*, a `static` table generated per component. It lists each cell (declaration
  name, kind, source span, type hash, which is the R13 hot-reload state key) and, for each `derived`, `watch` and view
  thunk, the cells it names directly. It is not used for correctness in v1, because runtime tracking decides. It feeds
  `wj explain-reactive` (planned) and an oracle test: every directly named cell on an unconditional path must appear in
  the runtime-observed dependency set.

#### 4.4.1 Reactive arguments

A view item such as `Text("Clicked ${count} times")` must re-run its argument when `count` changes. The callee's declared
parameter type decides: if the parameter is `std::reactive::Reactive<T>`, the argument is lowered to
`Reactive::dynamic(|| e)`, unless `e` is a literal or a `const`, which gives `Reactive::constant(e)`. Any other parameter
type gets the plain value, read once at setup. A UI library opts each prop in by its declared type. The compiler never
guesses which arguments are reactive. Structured interpolation (R4) is not needed for this: the whole string is one thunk.

### 4.5 `std::reactive` and run-time semantics (both engines)

The runtime follows UI ADR-0002 option C (arena graph, auto-tracking). It is written in Windjammer (Q4, decided 2026-12-09: "Windjammer first"), as one implementation in `std::reactive` that every engine
runs, with one declared surface (a `reactive.wji` declaration under `std`, rows in `docs/std_surface.toml`). There is no Rust
twin and no interpreter-native copy to keep in step. The compiler gaps it needs come first (section 6, steps R3-0a, R3-0b and R3-0c):
`Box<dyn Any>` (G2) or a typed-arena design that avoids it, and a global or thread-local state facility. Normative semantics, identical on every engine:

- **Tracking.** A read registers a dependency only while an observer is running: a `derived` body, a `watch` body, a
  `Reactive::dynamic` thunk, or a `Child::When` or `Child::Keyed` selector. Handlers run without an observer, so their
  reads are untracked. "Reads in view/derived/watch track; reads in handlers do not" (UI ADR-0002) is a run-time fact,
  not a compile-time classification.
- **Writes and batching.** Writes inside a handler, or inside `reactive::batch`, are batched. A write outside any batch
  is its own batch. At the end of the outermost batch, dirty memos are marked, and watches run once each, in creation
  order (topological over the owner tree). This is deterministic, with no thread or timer involved.
- **Memos** are lazy and cached. Equality cutoff uses `==`, so a cell type needs equality, which the compiler derives
  (ADR-0015 section 3 style).
- **Purity of `derived`.** A write to a cell inside a `derived` body is WJ0406 when it is lexically visible, including
  `f(state x)` inside the body. When it happens indirectly, through a handler called from the memo, it is run-time error
  WJ0412 with the same message on both engines.
- **Watch loops.** If one flush re-runs a `watch` more than 100 times, that is run-time error WJ0413, with the same
  message on both engines.
- **Glitch-freedom.** No observer sees a mix of old and new values within one flush. The spike tests in windjammer-ui
  `spikes/signal-bench` (glitch-freedom, equality cutoff, dynamic dependencies) are ported into the conformance suite.

### 4.6 `resource`

A `resource` needs async in both engines (R8). Until R8 passes its own parity gate, `resource` parses and type-checks,
and then is WJ0414 ("`resource` needs async support (R8)") from `wj check`, so `wj run`, `wj test --interpret` and
`wj build` all refuse it the same way. The parity rule is never traded for a partial feature. After R8: `resource u = e`,
where `e` is an async call, lowers to `Resource::new(|| async e)`. The resource re-runs when its tracked reads change, and
the previous task is cancelled through the owner scope. `match u { Loading => .., Failed(e) => .., Ready(v) => .. }` is an
ordinary match on `Resource`'s state enum.

### 4.7 Diagnostics

| Code | Kind | Message |
|---|---|---|
| WJ0403 | error | `state` / `derived` / `watch` / `resource` / `view` outside a `component` body |
| WJ0404 | error | component `C` has no `view` / has two `view` blocks |
| WJ0405 | error | `double` is `derived`, so it cannot be written (or passed as `state`) |
| WJ0406 | error | a `derived` body writes cell `x` at L:C; a derived value is computed only from reads |
| WJ0407 | error | `count.get()` is not a Windjammer form; a cell is read as `count` and written as `count = ..` (machine-applicable fix) |
| WJ0408 | error | `state mut x`: a cell is already changeable; drop `mut` |
| WJ0409 | error | `edit count`: a cell is not a place; pass `state count` to a `state` parameter, or copy it with `let mut c = count; f(edit c); count = c` |
| WJ0410 | error | `bump` declares `state c`; write `bump(state count)` / the argument has `state` but the parameter does not |
| WJ0411 | lint (warning) | cell `x` read during setup is not tracked; use `derived` or read it in the `view` |
| WJ0412 | run-time | cell `x` written while derived `d` was being computed |
| WJ0413 | run-time | `watch` at L:C re-ran more than 100 times in one update; it writes a cell it reads |
| WJ0414 | error | `resource` needs async support (R8) |
| WJ0423 | error | component-level `let mut n` is written inside a handler; declare it `state n` |
| WJ0424 | error | receiver of `m` is not settled before component `C` is lowered; declare the receiver |

**Code allocation.** WJ0400-WJ0424 is proposed as one block for this work. A tree-wide search of every
`windjammer-backup` branch, private-docs and windjammer-ui found no WJ04xx code. The `edit` work claims WJ02xx codes
(WJ0218, WJ0219 and WJ0220 on `lang/edit-marker-2`, plus WJ0212), so the two efforts do not collide. The block is confirmed through the code
registry (`src/diagnostics/codes_errors.rs`) when step R1-1 lands, and any unused code is never reused.

### 4.8 Interactions with explicit `mut` (ADR-0002) and `edit`: the conflict, resolved

**Question.** ADR-0002 (accepted) says locals need explicit `let mut`, and that mutability inference is never extended.
`state count = 0` followed by `count += 1`, with no `mut`, looks like a contradiction.

**Resolution: no conflict, and nothing is inferred.**

1. ADR-0002's rationale is that mutation must be **visible at the declaration** ("inferred mutability can cause
   surprising, unintended behavior"). `state` is an explicit declaration that the value changes, and a stronger one than
   `mut`, because it also says that observers are notified. The reader sees it where the name is introduced. Nothing is inferred.
2. The binding itself is immutable. `count` always names the same cell and cannot be rebound to another cell.
   `count = 5` is defined as a write *to the cell* (`set`), not a rebinding, exactly as `v[i] = 5` writes an element
   without rebinding `v`. WJ0051 still applies to every `let` local, unchanged.
3. `mut` on a cell is refused (WJ0408), so there is one spelling and no redundant form.
4. A plain local in a component that is written by a handler is refused (WJ0423), so `mut` never becomes an informal
   "reactive" marker.
5. `derived` and `resource` are read-only (WJ0405). Only the form that says "state" can be written.

**`edit` (owner-approved for 0.50.0).** The principle behind `edit` is that a call which changes the caller's data shows
it at the call. The `state` parameter marker applies the same principle to cells: `bump(state count)` shows at the call
that `bump` may change `count`. Without the marker, a helper taking a `State<int>` by plain value would change the
caller's cell invisibly, which `edit` was designed to prevent. Other rules:

- `edit count` on a cell is WJ0409. A cell is not a place, and copy-in/copy-out would silently change exclusivity semantics.
- `|edit v|` closures (guide heading "Functions and closures as values") are the lowering's update form. The user never writes them for cells.
- Cell writes through a place (`todos[i].done = true`) use the evaluation order of 4.2:
  indices and values first, then the update.
- `for t in mut todos` on a cell is a single update (4.2).

**Ownership single writer (ADR-0001).** The lowering emits calls and closures only. Clones, borrows and capture modes
come from the solver, seeded by `@handle` (`OWN-HANDLE`). The one solver fact the lowering *reads* is the published
receiver mode (4.2), which is consumption, not a second decision. The owner chose this route over treating every non-std method call as a read (Q2, 2026-12-09).

### 4.9 Test plan

Conformance programs (`tests/conformance_programs/`, `// expect:` oracles written independently) use a tiny
string-producing "view" library in the test itself, so the compiler gates never depend on windjammer-ui:

Pass on both engines (walker, resolved, JIT where it applies, and Rust):

- `counter_click`: simulate handler calls and print the flattened view.
- `derived_lazy_cached`: count evaluations.
- `equality_cutoff`
- `glitch_free_diamond`
- `dynamic_dependency`: a condition switches the read set.
- `watch_order_creation`
- `batch_in_handler_one_flush`
- `compound_assign_untracked_read`: a `watch` that does `n += 1` once does not loop.
- `place_write_update`: `todos[1].done = true`.
- `method_write_vs_read`: `push` notifies, `len` does not.
- `state_param_helper`
- `dispose_on_drop`: watches stop after `Mounted` is dropped.
- `keyed_rows_keep_identity`: a reorder runs no row builder.
- `reactive_arg_thunk`
- `component_children_spread`
- `metadata_oracle`: the static direct reads are a subset of the runtime deps.

Must fail (same code from `check`, `run` and `build`; ADR-0030):

- `state_outside_component` WJ0403
- `two_views` WJ0404
- `write_derived` WJ0405
- `derived_writes_state` WJ0406
- `state_get_spelled` WJ0407, and its machine-applicable fix round-trips
- `state_mut` WJ0408
- `edit_on_cell` WJ0409
- `state_marker_missing` and `state_marker_unexpected` WJ0410
- `resource_before_r8` WJ0414
- `let_mut_written_in_handler` WJ0423
- `same_scc_receiver` WJ0424

Run-time must-fail (identical message and exit status on both engines): `indirect_write_in_derived` WJ0412 and
`watch_self_loop` WJ0413.

Mutation checks: delete the untracked `peek` in the compound-assignment lowering, and `compound_assign_untracked_read`
must hit WJ0413. Lower every method call as a read, and `method_write_vs_read` must fail.

## 5. Parity gates (all three features)

| Gate | Pass condition |
|---|---|
| P1 conformance parity | Every *passing* program in sections 2.7, 3.6 and 4.9 is a corpus program (`docs/backends/CONFORMANCE.md`; the corpus holds run output only, `// expect:` and `// exit: N`, so it cannot hold a compile-time WJ code). Each passes `cargo test --release --test backend_conformance_test` (the Rust, Go and JS backends against oracles independent of every backend) and `cargo test --release --test interpreter_engine_parity_test` (walker and resolved tiers agree on stdout, stderr and exit status) |
| P2 refusal parity | Each must-fail case yields the same WJ code from `wj check`, `wj run` and `wj build` (ADR-0030); none is a translated rustc error (`WJ0099` count stays zero for these cases). The cases are `.wj` files in `tests/diagnostics/cases`, with their rendered messages as goldens, run by `tests/diagnostics_suite.rs` (`wj check`). **Planned:** that suite checks `wj check` only. A refusal-parity runner that runs each case through `check`, `run` and `build` and compares the code does not exist yet. Step R1-1 adds it, beside the first WJ04xx codes, and the later steps add their cases to it |
| P3 runtime conformance | The `std::reactive` suite (ported spike tests plus 4.5's semantics) passes on both engines, with the same trace of `watch` runs |
| P4 heuristic surface | `docs/heuristic-allowlist.toml` gains no entry; the new lowering module is added to `COUNTED_DIRS` in `tests/heuristic_surface_test.rs` with a count of zero |
| P5 single writer | **Planned:** ADR-0001 calls for a fitness test that forbids ownership writers outside `src/ir`, but no such test exists yet. Step R1-2 adds it as the test `ownership_single_writer_test`, and it must stay green. `OWN-HANDLE` appears in `wj explain-ownership` |
| P6 one way | `.get()` / `.set()` / `.update()` / `.peek()` on cells are WJ0407; the old `@component` struct path is deleted (R3-9); the std surface lists the `std::reactive` user surface and nothing else |
| P7 format and tools | The formatter round-trips every new form; the LSP semantic tokens mark the contextual words in position only |
| P8 agent-dx | The windjammer-ui SAMPLES.md counter and todo samples (minus `bind:`, R5) are written first-try by the haiku pilot arm at a rate measured against the builder-method baseline; a worse rate is reported, not hidden |

## 6. Implementation plan (ordered, with sizes)

Sizes: S is under 300 lines and about a day for one agent; M is 300-1200 lines; L is over 1200 lines. The sizes are
estimates and are re-measured after each step.

| Step | Work | Size | Depends on |
|---|---|---|---|
| R1-0 | Unknown attribute becomes an error in `wj check` (registry-driven, so `@handel` cannot pass); derive-helper pass-through is kept only for attributes a declared crate exports | S | none |
| R1-1 | `DecoratorKind::Handle`; declaration checks H1-H3 (WJ0400, WJ0401); claim the WJ04xx block in the registry; the refusal-parity runner of gate P2 | S | R1-0 |
| R1-2 | Solver seed `OWN-HANDLE`; the per-capture mode record (`ByCopy` or borrow) in the solver output, replacing the name-only `liveness::captures`; the single-writer fitness test (P5); Rust emission (bound-free Clone/Copy, `PhantomData`, `move` with borrow prelude); H6 check WJ0402; tests in 2.7 | M | R1-1, R12 capture facts |
| R2-0 | **Prerequisite:** cross-module named arguments and defaults from the DefId registry (convergence C3). Without it no UI library in another package can use R2 | L, owned by the C3 work | C3 |
| R2-1 | `std::tree::Children<T>` and `Child<T>` with `flatten`, on both engines | S | none |
| R2-2 | ADR-0018 amendment C2 (trailing parameter after defaults); C1 decision in the semantic pass; `key` and child-item parsing; lowering (3.3); WJ0416-WJ0422; tests in 3.6 | M | R2-0, R2-1 |
| R3-0a | **Prerequisite (Q4):** `Box<dyn Any>` support (G2), or a typed-arena design for the reactive graph that avoids it; the interpreter and the Rust backend agree on it | M-L, size set by the chosen route | none |
| R3-0b | **Prerequisite (Q4):** a global or thread-local state facility in the language, so `std::reactive` can hold its current observer and batch depth | M | none |
| R3-0c | **Prerequisite (Q4): std `.wj` bodies are executed code** (tracker t-6495a6). Today `std/*.wj` is declarations only (`std/README.md`, line 3: "behavior lives in the Rust runtime"), and stub bodies never run on any engine. A std module written in Windjammer therefore needs a mechanism that runs std `.wj` bodies on every engine, over declared native leaf intrinsics | L, size set by the chosen mechanism | none |
| R3-1 | `std::reactive` written in Windjammer (surface plus the one implementation); the conformance suite P3 | L | R1-2, R3-0a, R3-0b, R3-0c |
| R3-2 | Parse `component` and its forms, plus the `state` parameter and argument markers; formatter; highlighters; LSP tokens | M | none, can run in parallel |
| R3-3 | Shared lowering of cells (4.2-4.4): reads, writes, place and method updates using published receiver modes, handler closures, metadata table; WJ0403-WJ0411, WJ0423, WJ0424 | L | R3-1, R3-2, R2-2, `edit` (closure `edit` params and evaluation order) |
| R3-4 | `Reactive<T>` argument thunks (4.4.1) | S | R3-3 |
| R3-5 | Run-time errors WJ0412 and WJ0413 in both runtimes, with the identical-message gate | S | R3-1 |
| R3-6 | `resource`: WJ0414 now; full lowering after R8's parity gate | S now, M later | R8 |
| R3-7 | Agent-dx measurement (P8) and docs: book chapter, agent sheet rows, spec areas `HANDLE`, `CHILD` and `COMP` with SPEC ids | M | R3-4 |
| R3-8 | `wj explain-reactive` over the metadata table (planned command; not yet in the CLI) | S | R3-3 |
| R3-9 | Delete the `@component` struct path (`src/component_analyzer.rs`, `generate_component_impl`, `src/codegen/wasm_component_generator.rs` users), migrating its uses with `wj fix` | M | R3-3 |

Critical path: R1-0, R1-1, R1-2 and (in parallel) R3-0a, R3-0b and R3-0c, then R3-1, R3-3, R3-4. R2 waits on C3. R3-2 and R2-1 can start immediately in parallel.

## 7. Should R4 (structured interpolation) join?

**No. Keep R4 at P1, after R3-4.** R1-R3 do not need it. A reactive string argument becomes one thunk (4.4.1), and that
updates one text node, which is the outcome R4 aims for. What R4 adds is finer granularity *inside* one string (only
the changed segment is re-formatted), and that is a performance refinement to be measured after R3-4 on the windjammer-ui
benchmark. It never changes behavior. The only R4 precondition that R3 must preserve already holds: interpolation is its
own AST node down to lowering (ADR-0014, Phase 1 notes), so R4 can later lower `Reactive<string>` from that node to
`Template(parts, thunks)` without touching user code.

## 8. Decision record (owner, 2026-12-09)

All eight questions were decided on 2026-12-09 and recorded in the pull request comments of 2026-12-10. This page follows each decision.

| Q | Question | Decision (2026-12-09) | Consequence on this page |
|---|---|---|---|
| Q1 | Mutation spelling for cells | Keep the declaration form `state x = 0`. No `state mut` (a `state` is changeable by definition) and no `let mut x: State<T>` type form (`mut` means rebinding, and a type form would need hidden type-driven rewrites). Read-only reactive values are `derived`; constants are plain `let`. `state x` still lowers to a `State<T>` handle. | 4.1, 4.2, 4.8; `state mut` is WJ0408 |
| Q2 | How a method call on a cell chooses update or read | The callee's published receiver mode decides; a same-component cycle is WJ0424. | 4.2 table and receiver paragraph; WJ0424 and R3-3 |
| Q3 | `key` on child-block `for` | Required (WJ0417). | C5 in 3.2; WJ0417 |
| Q4 | Where `std::reactive` lives | "Windjammer first": written in Windjammer, not Rust with interpreter natives. This waits on G2 (`Box<dyn Any>`, or a typed-arena design that avoids it) and on a global or thread-local state facility, and std `.wj` bodies that run as code on every engine (today they are declarations only), all ahead of R3-1. | 4.5; steps R3-0a, R3-0b and R3-0c in section 6 |
| Q5 | The word `effect` | Rename the reactive block to `watch { }`, which avoids the clash with capability effects (ADR-0021). | `watch` throughout section 4, the WJ code messages, the test names and the ADR-0021 row in section 9 |
| Q6 | Passing cells to helpers | The `state` marker: `fn bump(state c: int)` called as `bump(state count)`, mirroring `edit`. | 4.3; WJ0410 |
| Q7 | Assignment-bodied closures | Stays an error; write `\|\| { count += 1 }`. Owner: "Consistent blocks, we want Windjammer to be consistent and uniform and unsurprising. One way." | Section 1 probe row; samples use the block form |
| Q8 | `for` / `if` / `match` as list expressions outside child blocks | Not allowed; lists elsewhere stay `.map` / `.filter` (ADR-0044). | Section 1 row for `let ys = for ..`; 3.1 |
| ADR-0018 | Amendment for #3 and #4 | Accepted, both parts: the declared parameter type decides whether a trailing block is a closure or children, and one trailing block may follow defaulted named arguments. | C1, C2 in 3.2; section 9 |

## 9. Conflicts with existing ADRs, and how each is resolved

| ADR | Apparent conflict | Resolution |
|---|---|---|
| [0002](../adr/0002-local-mutability.md) explicit `let mut` | `count += 1` without `mut` | No conflict: `state` is the explicit declaration, the binding never rebinds, and `mut` on cells is refused (4.8) |
| [0018](../adr/0018-expressiveness-phase-2.md) #3 defaults | required parameter after defaults is an error | Amendment C2: one final function-typed or `Children<T>` parameter may follow defaults (accepted by the owner, 2026-12-09) |
| [0018](../adr/0018-expressiveness-phase-2.md) #4 trailing block is a closure | the block becomes a child list | Amendment C1: the bound parameter's declared type decides; closure behavior is unchanged for function types |
| [0001](../adr/0001-ownership-truth.md) single writer | `@handle` and receiver-based lowering might decide ownership | `@handle` is a solver seed (pin); the lowering only reads published receiver modes |
| [0023](../adr/0023-interpreter-rust-crate-bridge.md)-era SPEC-ATTR-001 | unknown attributes are ignored by the interpreter and passed to rustc | R1-0 makes unregistered attributes an error; `@handle` is registered |
| WJ0023 (no `@derive(Copy)`) | `@handle` looks like a Copy derive | It is a checked identity contract that is independent of type parameters, which inference cannot express (2.1) |
| [0021](../adr/0021-effects-and-capabilities.md) vocabulary | `effect` already names capabilities | Decided (Q5, 2026-12-09): the reactive block is `watch { }`, so "effect" keeps its capability meaning |
| [0039](../adr/0039-stdlib-one-way.md) one way | sugar plus `.get()` / `.set()` would be two spellings | Cell accessors are not user surface (WJ0407); the legacy `@component` struct path is deleted (R3-9) |
| [0030](../adr/0030-interpreter-rejects-what-rustc-rejects.md) | `resource` cannot run interpreted before R8 | Refused identically everywhere (WJ0414) until R8 passes |
