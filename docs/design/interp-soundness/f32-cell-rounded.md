---
status: current
last_verified: d67a1ce6197d
---
# Soundness: an f32 cell read through a row view is a known rounded operand

[f32-scalars.md](f32-scalars.md) gives every f32 operation the walker's sequence `R(R(a) op R(b))`, where `R` is the
f32 rounding of a carrier (`x as f32 as f64`: `fdemote` + `fpromote`). A value the lowering knows to be unchanged by
`R` (`Val.r32` in `src/interpreter/resolved/jit/lower.rs`) is not rounded again as an operand. Until this note the
flag was set only for values machine code produced itself. [f32-rows.md](f32-rows.md) left a loaded cell unmarked, so
each use of `v[i].f` in an f32 operation cost two conversions.

This note marks the load of an f32 field of a `Vec` of structs (`v[i].f` through `Lo::row_load`) as known rounded.

**Claim.** Every value such a load hands to the unit satisfies `bits(R(x)) == bits(x)`. For such an `x` the skipped
rounding is the identity on all 64 bits, so the unit computes exactly what it computed before, which is what the
walker computes.

"Rounded" is meant bit for bit, and that excludes more than wide numbers: a signalling NaN is changed by `R` (the
conversion quiets it), so it does not count as rounded. Finite f32 values, both zeros, subnormals, infinities and
quiet NaNs whose payload fits an f32 do.

## Why the tag is not enough

The tempting argument is "the value has the tag `F32`, so its carrier is an f32". It is false. The walker holds
`Value::Float(x, F32)` with an `x` that `R` changes in several places, and none of them is a bug the engines disagree
on, because every f32 operation rounds its operands before using them:

| producer | what it leaves under the `F32` tag |
|---|---|
| `f32::from(n)` in `src/interpreter/builtins/std_fns.rs` | `n as f64`, for example 16777217.0 |
| `sum` and `product` of f32 values in `src/interpreter/builtins/seq.rs` | an f64 sum or product |
| values decoded from a host or an effect port (`src/interpreter/crate_host/wire.rs`, `src/interpreter/crate_host/stub.rs`, `src/interpreter/host_bridge.rs`, `src/interpreter/effect_port/codec.rs`) | the sender's f64 |
| `f32::from_bits` of a signalling NaN (`f32_bits_to_carrier` in `src/interpreter/value.rs`) | a signalling carrier |

Such a value moves into a cell unchanged: the walker's `retag` (a plain assignment) and `push` keep an f32 value as it
is, and only `coerce` (a typed `let`, a struct literal's field) applies `round_f32_carrier`, which keeps every NaN.
So a cell may hold a carrier that is not an f32, and the walker rounds it at each use. A unit that trusted the tag
would use 16777217.0 where the walker uses 16777216.0. `tests/engine_parity/jit_f32_cell_unrounded.wj` is that
program.

The claim therefore rests on checks made by the unit, not on the producers. The producers are listed for the parity
ledger; this stage changes none of them and does not depend on any of them being fixed.

## Where a loaded value comes from, and the check on each path

`Lo::load` in `src/interpreter/resolved/jit/lower_expr.rs` marks the result of `v[i].f` when the field is `f32` and
the access goes through `row_load`. The value reaches the unit on one of two paths:

1. **Through a view** (the fast block of `row_access` in `src/interpreter/resolved/jit/lower_rows.rs`, or a fast copy
   of a hoisted loop, `row_access_fast` in `src/interpreter/resolved/jit/hoist.rs`): the 8 bytes of the cell. Covered
   by the view invariant below.
2. **Through the helper** (`index_field_get`, the slow block: no view, or an index outside it): the walker's value,
   which may be anything. The unit checks it, `bits(R(x)) == bits(x)` (`Lo::fixed32`), and leaves the loop through the
   statement's exit when it fails. The exit is the one the helper's own failure takes, at the same point, so the
   closure engine runs the statement again from its start and nothing is replayed. Mutant `f32cellslow` drops the
   check.

Nothing else is marked: `v[i]` of a `Vec<f32>` (helper or packed view), `s.f` (helper), a map value and a variable
stay unknown and are rounded as before. An `f64` field read through a view is not marked (mutant `f32cellf64` marks
it; a `let y: f32 = v[i].d` then skips the rounding of its `coerce`).

## The view invariant: every f32 cell under a live view is rounded

A view exists from a successful `rows::fill` (`src/interpreter/resolved/jit/rows.rs`, the only place a view's table
is built, called only by `row_build`) until something clears it.

**At the build.** `fill` already required every typed field of every element to hold the shape's type. It now also
requires every `f32` field to be rounded (`kinds::cell_rounded`, the same bit comparison in Rust). One cell that is not
gives no view for the vector: every access is then the helper's, and the check of path 2 applies. A shape without an
`f32` field (`Shape.f32s`, set where the shape is built and never changed) keeps the former loop, so `f64` and integer
rows pay nothing. Mutant `f32cellfill` skips the requirement.

**While it lives.** A cell under a view is a field of an element the vector owns alone, in a body the local owns
alone (`Rc::get_mut` in `fill`), so it can be written only through that local, by this run of machine code. Every
writer that exists was examined:

| writer | reaches a cell under a live view? | why the invariant holds |
|---|---|---|
| row store `v[i].f = x` in place (`Lo::row_store`), `x` an open literal | yes | `row_cell` stores `R(x)`; an output of `R` is rounded |
| the same, `x` known rounded (`Val.r32`) | yes | every `r32` producer is an output of `R`, an exact integer conversion, a constant the walker rounded, the negation of one, or a marked load (the list is below) |
| the same, `x` an f32 not known rounded (a variable, a parameter, a load from another container) | yes | checked at the store: `fixed32(x)` is part of the fast block's condition, so an unrounded `x` takes the helper (next row). In a fast copy, which has no helper path, it leaves the loop before the store. Mutant `f32cellstore` drops the check |
| `v[i].f op= x` | yes | a load, `flt` and a store: `flt`'s result is `R` of something |
| row store into an `f64` or `i64` field | no f32 cell | the field's offset is another cell |
| helpers `index_field_set`, `field_set`, `index_set` | no | each calls `clear_rows` before it writes; the next view is a new `fill` |
| `push` (helper), struct construction, a call's return value, any statement the closures run (`run_stmt`: method calls, `swap`, `sort`, `extend`, deserialization, whole-element stores) | no | `push` and `run_stmt` call `clear_rows`; an element built or changed there is validated by the next `fill` |
| inline push, packed store views (`view_store`), `flush_push` | no | they write packed scalar bodies; a row vector's body is a `Values` body of structs |
| `map_insert`, `map_get`, `index_get`, `index_field_get`, `field_get`, `len`, `int_op`, `fmod`, `round`, `row_build` | no | they do not write a struct field of a vector element |
| a struct local held as field variables, written back at an exit or before a closure-run statement | no | it is a local, not an element; it becomes one only by a `push` or a store, which are rows above |
| a callee inlined into the unit (`inline_call`, pure callees only: [p3.md](p3.md)) | no | it stores nothing; its loads are the paths above |
| another unit (a function unit entered from a closure-run statement) | no | it runs under `run_stmt`, after the clear, with views of its own built by its own `fill` and written by the same checked stores |
| two locals naming one vector (`f(&mut v, &mut v)`) | yes, through either view | both views are validated and every store through either is checked, so neither can break the other's cells |

So the only writes to a cell under a live view are in-place row stores, and each of them writes a rounded value. With
the build check, the invariant holds from `fill` to the clear, and path 1 hands the unit only rounded values.

**The `r32` producers** (every `Val::f32` and every `r32: true` in `lower_expr.rs`): a folded f32 literal (the
walker's own `f as f32 as f64` of a finite literal); a suffixed integer literal (`i as f32 as f64`); `int_to_f32` (one
integer conversion, widened exactly); the result of `flt`, of an `f64`-to-f32 cast and of a literal `retag` (each
`round32`); `coerce` and an f32-to-f32 cast of an `r32` value (the value itself); `fneg` of one (the sign bit of a
rounded value, a quiet NaN included, does not make it unrounded); and the marked load. All are fixed by `R` bit for
bit. A `coerce` of an unknown f32 value is not marked: `K` keeps a signalling NaN.

## What the consumers do with the flag

`operand32` skips `R`, `cast` to f32 and `coerce` to f32 skip `K` (which is `R` except on a NaN, where it is the
identity), and a store into an f32 cell skips the check above. On a value fixed by `R` each skipped step returns its
argument unchanged, NaN or not, so no consumer needs a separate argument, and none is added for the two-NaN operand
choice: the operands the unit passes to the hardware are bit for bit the ones it passed before.

A looser rule, "rounded or any NaN", would keep views over signalling NaNs, and on x86_64 it would give the same bits
(the operation quiets whichever NaN it returns). It would hand the hardware a signalling operand where the walker
hands it a quieted one, which is a different input wherever a target prefers signalling operands. The strict rule
has no such case to argue. Its cost is that a vector holding a signalling NaN in an f32 field gets no view, and a
loop that reads that field leaves machine code at the read; the output is the walker's either way
(`tests/f32_parity/f32_row_views.wj` moves one between fields).

## Costs when the checks fail

They fail only for values the table of producers above makes, and failing is never wrong, only slower: no view for
the vector (helper calls), an exit at a load of such a cell, a helper store for such a value. Programs whose f32 cells
come from literals, casts and arithmetic never see them.

## Off switch and counter

`f32cellround` counts units compiled with at least one marked load. `nofast-f32cellround` (debug builds) marks
nothing, which is the lowering as it was; the build check and the store check stay on, since they are harmless
without the marking.

## Tests

- `tests/engine_parity/jit_f32_cell_unrounded.wj` (engines only: compiled Rust has no unrounded f32): part A puts
  16777217.0 into a cell before the loop and subtracts 16777216.0 from every cell (0 in the walker, 1 if the cell is
  trusted); part B stores the unrounded local inside the loop that reads it back; part C binds an `f64` cell beside an
  f32 one to an f32 local. `f32_cell_loads_are_known_rounded_operands` in
  `tests/interpreter_f32_compiled_bits_test.rs` compares the walker, the resolved engine and the eager machine-code
  run on it, and the engine-parity corpus runs it too.
- `tests/f32_parity/f32_cell_rounded.wj` (and its copy in `tests/engine_parity/`): the sound ways into a cell
  (operation results, literals, integer casts, a parameter, struct literals, pushes, moves, a quiet NaN) and loaded
  cells as operands, comparison operands, cast and `coerce` sources, in a whole function body and in hoisted loops.
  The walker, the resolved engine, the eager run and compiled Rust print the same bits.
- Counter `f32cellround` on both programs in `tests/interpreter_fast_paths_test.rs`, with its off switch.
- Mutants (debug builds, `WJ_JIT_MUTANT`, table `F32_MUTANTS` in `tests/interpreter_f32_compiled_bits_test.rs`), all
  killed by `jit_f32_cell_unrounded.wj`: `f32cellfill` and `f32cellslow` change part A, `f32cellstore` part B,
  `f32cellf64` part C. `nestcellfill` leaves the requirement out of `fill_nested` only (the view of a shape with
  nested structs) and is killed by part A of `tests/engine_parity/jit_f32_cell_nested_unrounded.wj`.
