---
status: current
last_verified: 6b470770bc1a
---
# Soundness: nested struct fields through row views (stage N3 of [interp-struct-loops-nested.md](../interp-struct-loops-nested.md))

A row view ([hoist.md](hoist.md), [f32-rows.md](f32-rows.md), `src/interpreter/resolved/jit/rows.rs`) lets machine
code read and write `v[i].f` in place. This note covers `v[i].a.f`, where `a` is a struct held in the element: the
entity with a `pos` and a `vel`. The claim is the flat one, one level down: what a unit reads from or stores into
`v[i].a.f` through a view is what the walker's read or copy-on-write store would read or leave there.

## Step 0: the packed-rows verdict

The plan asks first whether a packed layout (elements and their nested structs flattened into one row of scalars, no
`Rc` per element; recommendation 1 of the Goose research note, commit 87d1d654d, and the "future" alternative in
section 2.4 of the design) should replace the walk through the nested `Rc` for this stage.

**Verdict: no layout change for N3. The nested row view is the cheaper sound step; packed rows stay the end state.**

- Access cost is the same. The view's table holds, per element, the address of the element's field array and of each
  nested struct's field array, so `v[i].a.f` is the bound check, one table load and the payload access: instruction
  for instruction the flat access (the entry's offset in the table is a constant). A packed row would save the table
  load and nothing else in the loop body.
- What packed rows would save is the build: O(n) per unit entry for a view against O(1). On the ECS kernel that is
  three table entries per entity per frame, small beside the hundreds of instructions per entity the helper path
  cost before.
- What packed rows cost: the research note itself gives 1,500 to 3,000 lines as an estimate, not a measurement, and
  says the claim needs an instruction-count gate. Every generic reader of a `Vec` of structs (the walker, the
  closures, formatting, iteration, equality, every helper) must then materialize or understand the packed body, which
  is the class of protocol [vecinline.md](vecinline.md) and [pushlen.md](pushlen.md) had to pin one hazard at a time.
  The nested view adds no representation: the cells are the walker's own values.
- Nothing is lost by going first: lowering names a nested access as (nested field, leaf), so a later packed layout
  changes the address computation only.

## Step 1: what the unit knows about the element

`kinds::Shape` gains `nested`: for every field of the first element that holds a struct without a destructor identity,
the field's position and that struct's shape (its name, field names and scalar types). One level: a nested shape has
no nested shapes of its own, so `v[i].a.b.f` and a vector held in a struct stay closure-run statements, as before.
A shape with more than 64 nested struct fields (`used` is a 64-bit set) gets no nested view: `rows::fill_nested` refuses it and the loop runs closure-side with the walker's output (`tests/engine_parity/jit_nested_row_wide_shape.wj`, `a_shape_with_more_than_64_nested_structs_gets_no_nested_view`).
`shape_is` (the entry guard of every unit classified with the shape) compares the nested shapes too, so a unit
compiled for `pos: P { x: f32, y: f32 }` is not entered with another struct in `pos`.

`lower_expr.rs` gives `v[i].a.f` its own target form, lowered only when the shape has `a` as a nested struct and `f`
as a scalar field of it. Everything else about the statement is unchanged.

## Step 2: the helpers

`rt::index_nested_get` and `rt::index_nested_set` are the generic path, taken whenever there is no view.

- Both find the element, then `a` and `f` by the positions seen at entry, and check both names against the shape; a
  missing element, another name, a non-struct or a struct with a destructor identity fails the unit, and the closures
  run the statement (the walker's own error or result).
- The get returns the scalar's bits under the type code the unit was compiled for, or fails (`kinds::bits`).
- The set checks that the place exists, then makes every level unique on the way down (`Rc::make_mut` on the vector's
  body, on the element, on the nested struct) and stores through the walker's `retag`. That is the walker's
  copy-on-write store: a nested struct that someone else also holds is copied, never written. Mutant `nestwrite`
  writes the nested struct where it is.
- The set clears every row view before it touches anything, like every helper store: it may replace an element or a
  nested struct a view points into. It is not in `SAFE_CALLS`, so a loop that can reach it outside a row access's
  own slow path is never versioned ([hoist.md](hoist.md)). The get is read-only and is in `SAFE_CALLS`.

## Step 3: the view

**Table.** `rows::RowPlan` is the unit's record for one local: the element shape and the set of nested fields the
unit's code reaches through the view (`used`). The table has `1 + nested.len()` entries per element: the element's
field array, then one entry per nested field, which is that struct's field array when the field is used and 0 when it
is not. Code for nested field `j` exists only in a unit whose plan has bit `j` set, because lowering sets the bit
(`row_plan`) before it emits the access, and `row_build` reads the plan after compilation; so machine code never loads
an entry `fill` did not validate. A shape without nested structs has one entry per element and the code it had before.

**Build.** `rows::fill` keeps every flat condition (the vector's body uniquely owned and unpacked, every element a
uniquely owned struct of the shape with no destructor identity and exactly the shape's field types). For each used
nested field it adds `rows::nested`: the field holds a struct, `Rc::get_mut` succeeds on it, it has no destructor
identity, the nested shape's name, field count and field names, and every typed field holds exactly its type
(`kinds::ty_is`, which tells `f32` from `f64` and checks the integer representation). One failure and the vector gets
no view: every access takes the helper.

**Shared nested structs.** Sharing a nested struct is easy (`E { pos: p, vel: p }`, the same value pushed twice,
`let a = v[i].pos`), and it is a cost, never a wrong answer: `Rc::get_mut` fails, no view is built, and the helper's
`Rc::make_mut` copies on the first store. The build does not unshare on its own (section 5.4 of the design allows an
unshare pass or the fallback; this stage takes the fallback, so the build never allocates). Mutant `nestshare` builds
the view over a shared nested struct, and a store through it then shows in the other holder.

**Why a store in place is the walker's store.** With the body, the element and the nested struct each uniquely owned,
the walker's `descend` would call `Rc::make_mut` three times and copy nothing, then `retag` the cell. `row_store_ok`
admits only a value whose `retag` leaves the cell's type as it is, and `row_cell` applies the one rounding `retag`
does (an open literal stored into an `f32` cell; mutant `f32rowlit`). So the store writes the payload the walker
would write, into the cell the walker would write it to. The address is `nested field array + position * stride +
payload offset`, the flat formula on the nested array; mutant `nestpath` uses the next position.

**Lifetime.** A view lives no longer than a flat one, and by the same events: `Ctx::clear_rows` runs in `run_stmt`
(every closure-run statement), `push`, and every helper store (`index_set`, `index_field_set`, `index_nested_set`,
`field_set`). What can make a nested struct shared or replace it, inside a unit, is always one of those:

| event | how it runs | effect on views |
|---|---|---|
| `let a = v[i].pos`, `held.push(v[i].pos)` (an `Rc` clone of the nested struct) | closure-run statement | cleared by `run_stmt`; the next build sees the share and refuses until a store unshares it |
| `v[i].pos = P { .. }` (replaces the nested struct) | closure-run statement | cleared by `run_stmt` (mutant `rowstale` keeps them: the next store goes to the struct that was replaced) |
| `v.push(e)` in the loop (the element array may move) | `rt::push`, after `flush_push` | cleared; not in `SAFE_CALLS` |
| `v[i].a.f = x` with no view | `index_nested_set` | cleared before the store |
| a call, a `for` over the vector, anything not lowered | closure-run statement or a helper outside `SAFE_CALLS` | cleared, or the loop is not versioned |

No helper that leaves the views alone hands out a clone of an element or of a nested struct: the read helpers return
scalar bits, and a struct local in machine code is a copy of scalars, one variable per field. So while a view is
valid the counts it checked still hold, which is the flat argument of [hoist.md](hoist.md) and
[rowcache.md](rowcache.md) with one more `Rc` on the path.

**Hoisted form.** A versioned loop's preheader builds and checks the view by its key exactly as for flat rows; the
key names the plan entry, and the plan entry names the used nested fields. A nested access in the fast copy checks
the bound and reads its table entry; the per-loop hoisted element address (`HIdx`) is the element's own field array
and is not used for nested rows.

## What stays outside

- Paths two levels deep and vectors inside an element: closure-run, with the walker's result.
- `for mut p in v` writing `p.pos.x`: the walker's loop (stage N4 of the design).
- Reading or replacing a whole nested struct natively (the design's per-leaf form): closure-run for now.

## Tests

- `tests/f32_parity/f32_nested_rows.wj` (walker = resolved = eager = compiled Rust; also in `tests/engine_parity/`):
  nested reads and writes, mixed `f32`/`f64`/`int` nested fields, NaN payloads, a shared nested struct, a copy taken
  out and then the source mutated, a nested struct replaced inside the loop, a push inside the loop, a vector inside
  an element and a two-level path.
- `tests/engine_parity/jit_nested_row_open_literals.wj`: open literals stored into nested `f32` cells.
- `nested_struct_fields_are_read_and_written_through_row_views` in `tests/interpreter_f32_compiled_bits_test.rs`: the
  marked loops are machine code and the counters `nestview`, `rowview` and `hoisted` fire. `nestview` is in the gate of
  `tests/interpreter_fast_paths_test.rs`.
- Mutants (debug builds, `every_f32_rounding_rule_is_load_bearing`): `nestpath`, `nestshare`, `nestwrite` and
  `rowstale` are each killed by `tests/f32_parity/f32_nested_rows.wj`; `f32rowlit` by
  `tests/engine_parity/jit_nested_row_open_literals.wj`. `nestcellfill` (no `cell_rounded` requirement on the
  element's own f32 cells in `fill_nested`) is killed by `tests/engine_parity/jit_f32_cell_nested_unrounded.wj`.
