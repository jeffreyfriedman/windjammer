---
status: current
last_verified: bb563ebca325
---
# Soundness: `for` loops over a vector of structs in the closure engine (stage N4 of [interp-struct-loops-nested.md](../interp-struct-loops-nested.md), closure-engine step)

Until this stage two kinds of `for` loop over a collection ran as walker islands inside compiled functions: a loop
whose variable the body changes (`for mut p in v`), and a loop over a boxed local, which may hold a reference (a
parameter the function changes). The ECS kernel's `integrate` is the first kind: one island per frame, and every
local the loop named boxed for it. Both kinds are now closure-engine code (`src/interpreter/resolved/forloop.rs`).
The claim: each loop does, element for element and in the walker's order, what the walker's loop
(`exec_for` in `src/interpreter/eval_stmt.rs`) does, on every exit.

The argument is by shared code, not by a re-derivation. The closure-engine loop decides which form it is with the
walker's own predicates, finds the vector with the walker's own place resolution, reads and writes elements through
the walker's `Place`, and builds a by-reference source with the walker's own function. What is left to argue is the
order of those calls and the handling of the loop variable's slot.

## The three forms

The walker chooses a form from the loop's syntax and from the value the iterable has when the loop starts. The same
two tests, in the same order, are made by `for_stmt`.

| Loop | Form | Length | What the variable is | Changes to the variable | A change to `v[j]` made by the body through a callee |
|---|---|---|---|---|---|
| `for mut p in v`, `for mut e in w.items` (a place; the body changes the variable) | write-back | read once at the start | a copy of the element, read when its turn starts | stored back into the element when the turn ends (also on `break`, `continue` and `return`; not when the body fails) | seen for a later element; for the current element it is overwritten by the turn's store |
| `for p in v` where `v` holds a reference (a parameter the function changes), `for p in &mut v`, `for p in v.iter_mut()` | by reference | read once at the start | a reference to the element | go straight to the element | seen, also for the current element |
| `for p in v` where `v` holds the vector, `for p in &v`, `for p in v.iter()`, a call's result | by value | the collection as it was at the start | the element as it was at the start | stay in the variable | not seen |

A pushed element is never visited in any form, since the length is read once. In the write-back form an element that
is gone when its turn ends (the body emptied the vector through a callee) is the walker's index error, raised with
the variable still bound.

`wj check` rejects a body that changes the vector it iterates directly (WJ0202) and a body that changes a variable
not bound with `mut` (WJ0051). The interpreter therefore meets a vector changed under its loop only through a callee
or a second name, and the programs below reach it that way.

## Write-back

`for_stmt` takes this form when `Interpreter::is_place_expr` holds for the iterable and `analysis::loop_var_mutated`
holds for the body: the walker's condition, evaluated on the same syntax tree. At run time `place::resolver` resolves
the iterable with `resolve_place_in` (`src/interpreter/resolved/place.rs`, the routine assignments already use), and
the form is taken only if the place reads as a vector; otherwise the loop goes on as the walker does, by evaluating
the iterable. Then, per turn (`write_back`):

1. The element's place is `place.proj(Proj::Index(i))` and the variable is bound to `elem.read()`. The element is read
   again every turn, so a change a callee made to a later element is seen when that element's turn comes.
2. The body runs. Its locals are not released yet.
3. Unless the body failed, the element is read again (this is where a vanished element fails the loop) and the
   variable's value is written with `elem.write`. `Place::write` is the walker's store: it copies on write through
   every shared `Rc` on the path, so a vector or an element shared with another owner is never written through.
4. The iteration's locals are released (`osr::close_block`, what `scoped` does for every block), then `break`,
   `continue` and `return` are told apart by the walker's `loop_exit`.

The variable is read from its own slot. A `let p = ..` in the body that shadows the name is another slot, so it is
not what gets stored, as in the walker, which looks the binding up by slot before the body runs. A variable that is
boxed (a closure captured it) is read through its walker slot, which is the slot the closure writes.

A failed store reports the locals with the variable included, because the walker fails before it pops the
iteration's scope. `write_back` attaches the locals at that point for the same reason.

The copy in step 1 is a value copy: binding it shares the element's `Rc` with the vector, and the first store through
the variable copies it. This is the walker's cost model too, and it is why a write through the variable is never
visible in `v[i]` before the turn ends.

## By reference

A boxed local is read raw (`island::read_boxed_raw`), `&mut v` becomes a reference to the resolved place as in the
walker's evaluation of `&mut`, and an expression the compiler classifies as possibly a reference keeps its raw value.
`Interpreter::for_source`, extracted from the walker's loop and still called by it, turns a reference to a vector into
one reference per element and a reference to a map into (key, reference) pairs. Since an item may be a reference, the
loop variable is a boxed local in this form, so reads follow the reference and stores go through it, by the rules
every boxed local already obeys.

A boxed local that holds the vector itself (boxed for another reason) is not a reference: `for_source` returns it
unchanged and the loop is the by-value form, as in the walker.

## What is not covered

- Tuple patterns (`for (k, mut v) in ..`) stay walker islands.
- No machine code is generated for these loops. Inside a machine-code loop or function unit a collection `for` is a
  closure-run statement, as the island was, under the same rules as any closure-run statement (pending pushes flushed
  and row views cleared around it). The design's native write-back unit needs struct locals with nested fields and a
  write-back loop level, neither of which exists yet, and is left to a later stage.

## The compiled build

The parity programs under `tests/f32_parity/` are also built and run as Rust
(`tests/interpreter_f32_compiled_bits_test.rs`). The build iterates `&mut` where the body changes the variable and a
copy otherwise, which agrees with the three forms on those programs.

One shape is kept out of the compiled comparison: a function whose `Vec` parameter has inferred ownership and is
changed only through a loop variable (`fn integrate(v: Vec<E>, dt: f32) { for mut p in v { p.pos.x += .. } }`). The
interpreter writes through, in every engine; the build borrows the parameter immutably and iterates copies, so the
loop changes nothing. The disagreement predates this stage, is between the walker and the code generator, and is
recorded here so that the interpreter-only program `tests/engine_parity/forin_struct_alias.wj` is not mistaken for
coverage of it.

## Tests

- `tests/f32_parity/forin_struct.wj` (the same text is `tests/engine_parity/forin_struct.wj`): every form, early
  `return`, `break` and `continue`, nested loops, a vector in a struct field, copy then change, shared elements.
  Walker, closures, eager machine code and the compiled build print the same lines.
- `tests/engine_parity/forin_struct_alias.wj`: the vector changed by a callee during its loop (a push, a later
  element, the current element), nested write-back loops over one vector, a shadowed loop variable, a closure holding
  the variable.
- `tests/engine_parity/forin_struct_shrunk.wj`: the vector emptied by a callee; the error text, the locals and the
  exit code are the walker's.
- `tests/engine_parity/forin_struct_shrunk_locals.wj`: the same failure after the body declared locals; the `locals in` listing (parity compares stderr) is the walker's, body locals included. Not modelled: a loop nested in other scopes, where the walker's leaked scope mark drops variables at the enclosing pops.
- Counters `forwb` and `forref` (`tests/interpreter_fast_paths_test.rs`); `struct_for_loops_are_not_walker_islands`
  bounds the islands of the parity program and of the ECS kernel.
- Mutants (debug builds, `F32_MUTANTS`): `wbskip` (no store back), `wbstale` (elements read once at the start),
  `wblen` (length read again each turn), `forrefsnap` (a reference iterated as a copy), `forsnapref` (a held vector
  iterated by reference).
