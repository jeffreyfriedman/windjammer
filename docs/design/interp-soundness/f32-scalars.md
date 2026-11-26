---
status: current
last_verified: 71bb80f6e8ac
---
# Soundness: f32 scalars in machine-code units (stage F1 of [interp-f32-units.md](../interp-f32-units.md))

An `f32` local, parameter or temporary is a unit scalar: `Ty::Flt(FloatTy::F32)`. The code is `ty_of` and `from_code` in
`src/interpreter/resolved/jit/kinds.rs` and `flt`, `cast`, `coerce`, `retag`, `method`, `literal` in
`src/interpreter/resolved/jit/lower_expr.rs`. The claim: a unit computes, for every f32 construct it accepts, the same
64 bits the walker's `Value::Float(f64, F32)` would hold, so the value a unit hands back is the walker's value.

## Carrier

The design's decision (section 3.2 of the design) is the rounded-f64 carrier, and this stage follows it. An f32 value in a
unit is a Cranelift `F64` holding exactly the walker's payload: the f32 value widened, or for a NaN the carrier
`value::f32_bits_to_carrier` builds (sign, all-ones exponent, the 23-bit payload shifted left by 29). `cty` is unchanged,
so spill slots, the OSR buffer, exits and helper signatures move the same 64 bits they move for an `f64`. There are no
native single-precision registers (stage F6 of the design stays an option).

## Rounding points

`R(x)` is `fpromote(fdemote(x))`: `cvtsd2ss` + `cvtss2sd` on x86_64, `fcvt` twice on aarch64, which are the instructions
rustc emits for the walker's own `x as f32 as f64`. `K(x)` is `select(x is NaN, x, R(x))`, the image of
`value::round_f32_carrier`. Each row is the walker's formula and the unit's lowering of it.

| construct | walker | unit |
|---|---|---|
| `a op b`, `op` in `+ - * /`, result type f32 | `ops::float_binary`: round both operands, compute in f64, round the result | `R(R(a) op R(b))` with `fadd`/`fsub`/`fmul`/`fdiv` on F64 |
| `a % b` | the same around the f64 `%` | `R(rt::fmod(R(a), R(b)))` |
| comparison | the f64 comparison of the rounded operands | `fcmp(cc, R(a), R(b))` |
| an integer literal operand | `i as f64`, then an operand like any other | `fcvt_from_sint F64`, then `R` as an operand |
| `-x` | `-f`, no rounding | `fneg` |
| float literal the compiled program types `f32` | `Interpreter::float_literal`: `f as f32 as f64` | the walker's value as an `f64const` (`float_literal_at`) |
| `16777217_f32` | `i as f32 as f64` | the same constant, computed at lowering |
| `x = <open literal>` with `x: f32` (`retag`) | `n as f32 as f64` | `R(v)` |
| `x = <integer literal>` with `x: f32`, `let x: f32 = <integer literal>` | `n as f32 as f64`: one rounding | `fpromote(fcvt_from_sint F32 (n))` |
| `let x: f32 = <float>` (`coerce`) | `round_f32_carrier` | `K(v)` |
| `sqrt abs floor ceil trunc round` | `fl(f64 function)`: `round_f32_carrier` of the result | `K(op(v))`; `round` is `rt::round` (half away from zero), never Cranelift's `nearest` |
| `i as f32`, any integer width | `i as f32 as f64`: ONE rounding | `fpromote(fcvt_from_sint F32 (i))`, `fcvt_from_uint` for `u64`/`usize`; never `fcvt .. F64` plus a demote, which rounds twice |
| `x as f32`, `x` an f64 or an open literal | `f as f32 as f64` | `R(v)` |
| `x as f32`, `x` an f32 | identity on a NaN, else `f as f32 as f64` | `K(v)` |
| `x as f64`, `x` an f32 | the payload; a NaN gets the quiet bit (bit 51) | `select(x is NaN, x with bit 51 set, x)` |
| `x as iN/uN` | truncation, saturation, NaN to 0, on the payload | the f64 cast lowering on the carrier, unchanged |

Why the f64 computation gives the f32 result: for `+ - * /` and `sqrt` the f64 result of f32 operands, rounded to f32, is
the correctly rounded f32 result (f64 has more than 2 x 24 + 2 significant bits), and `%` is exact in both widths. This
is the walker's argument, and it is what makes the walker agree with compiled Rust; the unit only has to repeat the
walker's instruction sequence, which it does, so the unit needs no theorem of its own.

A multiply followed by an add cannot fuse: there is an `R` between them, and the lowering never emits `fma`.

**Operand rounding elision.** `Val.r32` marks a value that `R` leaves bit-identical: the result of an `R`, of the
integer conversion, a folded f32 constant, and the negation of such a value. `operand32` skips `R` for those and for
nothing else. A variable or a parameter is never marked: its carrier is rounded again as an operand, exactly as the
walker does, so the unit does not depend on every `Value::Float(_, F32)` in the program being rounded. The result `R`
is never skipped.

## NaN, infinity, -0.0, subnormals

- Float operations do not trap, so f32 adds no exit and no guard. Division by zero and overflow give the IEEE
  infinity or NaN; `fdemote` overflows to infinity as `as f32` does.
- `-0.0` is a value like any other: `fneg` flips the sign bit, and comparisons use the f64 `fcmp`, where `-0.0 == 0.0`.
- Subnormals: neither the interpreter nor a unit sets flush-to-zero or denormals-are-zero, and they share the thread's
  control register.
- A NaN that is only moved keeps its bits. A variable copy, `let x: f32 = y` (`K`), `-x` (`fneg`), `abs` (`fabs`, then
  `K`) and `x as f32` on an f32 (`K`) never pass a NaN through `R`, so a signalling NaN stays signalling
  (`f32::from_bits(0x7f800001)` comes back as `0x7f800001`).
- Arithmetic on a NaN quiets it, in the walker and in the unit, through the same instructions. When both operands are
  NaNs with different payloads, which payload survives is not argued (Cranelift may order the operands of `fadd`/`fmul`
  differently from the interpreter binary); the f64 units have the same exposure, and Rust does not define it. The
  parity programs print an arithmetic NaN as a flag, not as bits.

## Comparisons

The condition codes are the f64 path's: `Eq` ordered-equal, `Ne` unordered-or-not-equal, `Lt Le Gt Ge` ordered. With a
NaN operand every comparison is false except `!=`. Both operands are rounded first, so an open literal compares as its
f32 value (`near == 0.1` with `near` the f32 nearest 0.1 is true).

## Entry, exits, deopt

An f32 local enters a unit through the scalar classification of `osr::classify` (`ty_of`), as `Class::Scalar(Flt(F32))`,
and its payload is read with `kinds::bits`. Every exit (the end of the unit, a bail, a statement run by its closure
code) writes a live f32 variable back with `kinds::value`, which rebuilds `Value::Float(f64::from_bits(x), F32)`: the
same tag and the same 64 bits, so the walker continues with the value it would have computed. A slot that is an f32 at
one entry and an f64 at another fails the class test and gets its own classification (or the loop does not enter),
as for any scalar type. After a closure-run statement the variable is reloaded with `kinds::bits`, which demands the
exact tag; another tag leaves the unit. Function units (`fnunit2.md`) read f32 parameters the same way.

## Decisions the design leaves open

- The design's lowering table was written when a literal could sit unrounded under the F32 tag (ledger L3). L3 is
  fixed, so the unit follows the walker as it is now: `retag` and the literal constant round. Operand rounding of
  variables is kept (the conservative choice: correct whether or not every producer rounds).
- An f32 beside an f64 in one operation is refused (rustc rejects the program; the design says the same).
- The off switch is `nofast-f32units` (the design names it `f32`): the fast-path gate derives a switch from the counter's
  name, and one name for both keeps `the_firing_gate_notices_each_disabled_path` working.

## What stays refused

- An f32 inside a struct, a vector or a map is not a scalar (`part_ty_of`): shapes carry no f32 field type, an f32
  vector's element class is unknown, so reads of f32 fields and elements, row views, read views and struct locals with
  f32 fields are refused as before. Stores of an f32 into a vector, a field or a map, and a struct literal with an f32
  field, are refused too (`not_f32`). These are stages F2 and F3 of the design.
- Methods other than `sqrt abs floor ceil trunc round`: `min max clamp`, the transcendentals, `to_bits`, `from_bits`
  (stages F4 and F5).
- f32 mixed with f64 in one operation; `i128`/`u128` casts.

## Tests

- `tests/f32_parity/f32_jit_*.wj`, run by `cargo test --release --test f32_bits`: the walker, the resolved engine, the
  resolved engine with every loop eager in machine code and the compiled Rust program print the same bits, including
  the f64 widening of each result (the carrier itself).
- `tests/engine_parity/jit_f32_open_literals.wj`: open and integer literals beside an f32, engines only.
- Counter `f32units` in `tests/interpreter_fast_paths_test.rs`: the programs really run f32 units.
- Mutants (debug builds, `WJ_JIT_MUTANT`), each changing a parity program's output: `f32noround`, `f32endround`,
  `f32litcmp`, `f32nearest`, `f32operand`, `f32nofold`, `f32cast`.
