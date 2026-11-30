---
status: current
last_verified: d67a1ce6197d
---
# Soundness: f32 in struct fields, vectors and maps (stage F2 of [interp-f32-units.md](../interp-f32-units.md))

[f32-scalars.md](f32-scalars.md) made an `f32` local a unit scalar: a Cranelift `F64` holding the walker's payload of
`Value::Float(f64, F32)` (the carrier). This note covers the same value held in a container: a struct field, a vector
element, a map value. The claim is the same one: whatever a unit reads from or writes into a container is the 64 bits
the walker would read or write, under the tag `F32`.

## Step 1: stores and loads through the helpers

`ty_of` in `src/interpreter/resolved/jit/kinds.rs` is the one classification of a scalar, for locals and for parts of
containers. A struct's `Shape` carries `Ty::Flt(F32)` for an f32 field, a `Vec<f32>` has `Elem::Scalar(Flt(F32))`, a
map with f32 values has that value class, and a struct local whose fields are scalars (f32 ones included) is a
`Class::Value`, held as one variable per field.

Every helper is keyed by the type code (`kinds::code`, 102 for f32) and rebuilds the walker's value with `kinds::value`,
so a read asked for code 102 fails into the existing bail unless the value has exactly the `F32` tag, and a store hands
the walker's own store function a `Value::Float(bits, F32)`:

| construct | walker | unit |
|---|---|---|
| `v[i]`, `s.f`, `v[i].f` read | the value | `index_get`, `field_get`, `index_field_get` with code 102: the payload's bits (`kinds::bits`) |
| `v[i] = x`, `s.f = x`, `v[i].f = x`, `x` an f32 | `retag` leaves a value of the same width as it is | the helper with the bits and code 102 |
| the same with `x` an open literal | `retag` rounds: `n as f32 as f64` | the helper with the literal's bits and code 101; the helper's `retag` rounds |
| `v.push(x)`, `m.insert(k, x)` | the value | `push`, `map_insert` with the bits and the code |
| `S { f: e }` with `f: f32` | `coerce` to the declared type (`round_f32_carrier`) | `coerce` (the scalar note's `K`), then one variable per field |
| `a op= b` on a field or an element | load, the f32 operation, store | `load`, `flt` (the scalar note's rounding sequence), `store` |

Packed vectors: a `Vec<f32>` body is `Packed::Float(Vec<f64>, F32)`, eight bytes per element. Store and read views are
keyed by `view_key(slot, type)`, which contains the code, so a view of an `f32` vector never answers an `f64` access.
A store through a view writes the bits of an `F32`-typed value; an open literal has another key and takes the helper,
whose `retag` rounds it. `packed_set` writes in place only when the value's type is the packing's.

Nothing is rounded on a load, and nothing is rounded on a store of an `F32`-typed value: the walker does neither. An
f32 read through a helper or a packed view is not marked as known rounded (`Val.r32`), so as an operand it is rounded
like any variable. A field read through a row view is marked: [f32-cell-rounded.md](f32-cell-rounded.md).

## Step 2: f32 fields through row views

A row view ([hoist.md](hoist.md), `src/interpreter/resolved/jit/rows.rs`) gives machine code the address of every
element's field array of a `Vec` of structs, so `v[i].f` is a bound check and one load or store. `rows::row_field` now
admits `Ty::Flt(F32)` beside `f64` and `i64`.

**Cell format.** An f32 field's cell is the walker's own `Value::Float(f64, F32)` inside the element's field array:
the payload is the 8-byte carrier at `Layout::float`, the offset an `f64` field's payload has (the width tag is a
separate byte of the `Value`, which machine code never reads or writes). There is no 4-byte cell anywhere. What tells
an f32 cell from an f64 one is the type in the `Shape`: `rows::fill` builds a view only if every typed field of every
element holds exactly the shape's type (`kinds::ty_is`, which compares the tag), and the view's key carries the shape's
index in the unit's plan, so a unit compiled for `x: f32` never uses a view validated for another shape. Mutant
`f32rowwidth` reads and writes the cell as a 4-byte single.

**Rounding points.** They are the walker's, and there is exactly one:

| access | walker | unit, through the view |
|---|---|---|
| read `v[i].f` | the value | load the 8 bytes; no rounding. The value is known rounded, because a view covers only cells that hold an f32 ([f32-cell-rounded.md](f32-cell-rounded.md)), so an f32 operation does not round it again |
| `v[i].f = x`, `x` an f32 | `retag` keeps the value as it is | store `x`'s 8 bytes; no rounding (the tag in the cell is already `F32`). An `x` not known rounded is stored in place only if it is an f32, else by the helper ([f32-cell-rounded.md](f32-cell-rounded.md)) |
| `v[i].f = <open literal>` | `retag`: `n as f32 as f64`, tag `F32` | `R(x)` (`fdemote` + `fpromote`), then store (`row_cell` in `lower_expr.rs`); mutant `f32rowlit` stores the literal's f64 bits |
| `v[i].f = 0.1` where the compiled program types the literal `f32` | the literal is an f32 value already (`Interpreter::float_literal`) | the row above for an f32 value: the folded constant's bits |
| `v[i].f op= x` | read, the f32 operation, store | load, `flt` (which rounds operands and result), store |
| `v[i].f = <integer literal>` | `retag`: one `i as f32` rounding | not through the view (`row_store_ok` is false): the helper's `retag` |

The slow path of the same statement (no view, or the index out of the view's bound) calls `index_field_set` with the
unrounded literal and code 101, and the helper's `retag` rounds: both paths leave the same bits and the same tag.

**View lifetime: unchanged.** The rules are the ones the f64 rows have; f32 adds none and removes none.

- A view is built by `row_build` after a helper reached the vector, and only when every f32 field holds an f32
  ([f32-cell-rounded.md](f32-cell-rounded.md)) and the vector's body and every element
  are uniquely owned (`Rc::get_mut` on the body and on each element in `fill`), so a store in place is the walker's
  copy-on-write store with nothing to copy. An element someone else also holds (the same struct value pushed twice, a
  copy of the vector taken earlier, an element copied out) gives no view: every access of the loop then calls the
  helper, whose `Rc::make_mut` copies before it writes. Mutant `rowshared` builds the view anyway.
- A view is used only inside one contiguous run of machine code. Every closure-run statement (`rt::run_stmt`) clears
  all views before its code runs, because that code may share, replace or retype an element; so do `push` and every
  helper store (`clear_rows`). Mutant `rowstale` keeps the views across a closure-run statement.
- Views do not survive the unit: a new entry starts with none ([rowcache.md](rowcache.md)).
- A hoisted view ([hoist.md](hoist.md)) is the same view checked once at a preheader; its offset uses `Layout::float`
  for every float width.

Nested sharing is a performance hazard, not a soundness one: a vector whose elements share structs never gets a view
until stores have unshared every element, and the loop runs through the helpers meanwhile.

## NaN payloads

A load and a store move 64 bits, through a helper, a packed view or a row view. A signalling NaN
(`f32::from_bits(0x7f800001)`) stored into an element or a field and read back keeps its payload and stays signalling,
as in the walker; `f32_jit_containers.wj` and `f32_row_views.wj` print it. The carrier of an f32 NaN in a cell is
whatever the walker put there (`value::f32_bits_to_carrier`); machine code never converts it. Arithmetic on a NaN read
from a cell is the scalar note's case: the operand rounding quiets it, in the walker and in the unit alike, and the
two-NaN operand choice is not argued there or here.

## Exits and deopt

Container stores happen in place when the statement runs, exactly as the walker's, so an exit has nothing to undo or
replay: a bail in the middle of a statement leaves the fields written so far by earlier statements, and the closure
engine runs the bailing statement again from its start (a statement's stores come after its last bail point: the
bound check of a row store is taken before the store). A struct local held as field variables is written back at
every exit and before every closure-run statement with `kinds::value`, which rebuilds `Value::Float(bits, F32)` per
field, so the frame the walker continues in holds the struct it would have built itself. An f32 field adds no exit
and no guard beyond the view's key and bound, and the checks of [f32-cell-rounded.md](f32-cell-rounded.md), which sit
where the bound check sits: before the store.

## What stays refused

- `let b = v[i]`, a struct-valued copy of an element, for every width. The copy would have to be the walker's (a
  shared struct, its destructor identity, its `copy` flag), and the element shapes machine code keeps do not record a
  destructor identity. The conservative choice: the statement runs in the closures.
- Nested paths (`v[i].pos.x`), for every width: `target` in `lower_expr.rs` has no nested form, and a nested struct
  field has no scalar type in the shape. This is the nested row path of
  [interp-struct-vec-loops.md](../interp-struct-vec-loops.md).
- An integer literal stored into an f32 field through a view (it takes the helper), `bool` and narrow integer fields
  through a view (as before), f32 beside f64.

## Decisions left open by the design

- A value loaded from a cell was not marked known rounded at this stage. [f32-cell-rounded.md](f32-cell-rounded.md)
  marks the row-view load. It does not rest on a producer invariant (there is none: some producers leave an unrounded
  carrier under the `F32` tag); the view and the stores through it check the cells.
- `f32rowwidth` is implemented as a 4-byte access (the cell's width); the design names the int payload offset, which
  in this layout is a neighbouring field of the same `Value` and gives a weaker mutant.

## Tests

- `tests/f32_parity/f32_jit_containers.wj` (and its copy in `tests/engine_parity/`): pushes, element loads and stores,
  literal stores, struct locals, struct literals, fields of a `Vec` of structs, a struct behind a parameter, a NaN
  payload, map values. `cargo test --release --test f32_bits` compares the walker, the resolved engine, the eager
  machine-code run and compiled Rust, and requires that no loop of the program is refused.
- `tests/f32_parity/f32_row_views.wj` (and its copy): pair loops and a whole function body over f32 fields, literal
  stores, a NaN moved between fields, a copy of the vector taken before the loop, three elements sharing one struct,
  and an element copied out by a closure-run statement in the middle of a loop that holds a view.
  `f32_struct_fields_are_read_and_written_through_row_views` requires the views and the hoisting.
- Counters `rowview`, `hoisted`, `f32units`, `fnunit` on that program in `tests/interpreter_fast_paths_test.rs`.
- `tests/engine_parity/jit_f32_row_open_literals.wj` (engines only): open literals stored into the f32 fields of a
  generic struct, whose literals the compiled program's types do not reach; it prints the cells' 64 bits through
  `as f64`, the one place an unrounded payload shows.
- Mutants (debug builds, `WJ_JIT_MUTANT`, table `F32_MUTANTS` in `tests/interpreter_f32_compiled_bits_test.rs`):
  `f32rowwidth`, `rowshared` and `rowstale` change the output of `f32_row_views.wj`; `f32rowlit` changes
  `jit_f32_row_open_literals.wj`.
