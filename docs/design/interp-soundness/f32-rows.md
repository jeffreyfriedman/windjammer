---
status: current
last_verified: 8711327f6c59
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
f32 read from a container is not marked as known rounded (`Val.r32`), so as an operand it is rounded like any variable.

## NaN payloads

A load and a store move 64 bits. A signalling NaN (`f32::from_bits(0x7f800001)`) stored into an element or a field and
read back keeps its payload and stays signalling, as in the walker; `tests/f32_parity/f32_jit_containers.wj` prints it.

## Exits and deopt

Container stores happen in place when the statement runs, exactly as the walker's, so an exit has nothing to undo or
replay. A struct local held as field variables is written back at every exit and before every closure-run statement
with `kinds::value`, which rebuilds `Value::Float(bits, F32)` per field.

## What stays refused

- An f32 field of a struct inside a vector is read and written through the helpers, not through a row view
  (`rows::row_field` admits `f64` and `i64`).
- `let b = v[i]` (a struct-valued copy of an element) and nested paths (`v[i].pos.x`) are refused for every width.

## Tests

- `tests/f32_parity/f32_jit_containers.wj` (and its copy in `tests/engine_parity/`): pushes, element loads and stores,
  literal stores, struct locals, struct literals, fields of a `Vec` of structs, a struct behind a parameter, a NaN
  payload, map values. `cargo test --release --test f32_bits` compares the walker, the resolved engine, the eager
  machine-code run and compiled Rust, and requires that no loop of the program is refused.
