---
status: current
last_verified: b4909b4468da
---
# Declared-type guards: `let` value patterns and native iteration

Four guards of [interp-declared-type-guards.md](../interp-declared-type-guards.md) decided by a name where the walker
decides by a declaration or a type. Three are fixed; guard 1 needed no fix. This note says why the fixed forms are
observationally the walker, and records the invariant that keeps guard 1 so.

## `let` value patterns (guard 5)

**Invariant.** A compound `let` pattern declares a slot only for names the walker binds. The walker's `match_pattern`
treats `None` and any enum's variant name, written as an identifier inside a tuple or variant pattern, as a value to
compare, and binds nothing. A slot declared for such a name stayed unbound, shadowed an outer local of that name, and
`read_boxed*` then fell back to module scope, so the closure engine read the variant or failed where the walker read
the outer local.

**Guard.** `Statement::Let` compilation in `src/interpreter/resolved/compile.rs` drops names for which
`matching::value_pattern` holds (the filter `match` arms already use). A lone identifier pattern is bound directly by the
walker's `let` and is left alone. No run-time cost.

**Pinned by.** `tests/engine_parity/let_value_pattern_shadow.wj` (walker output is the oracle, `--test engine_parity`);
mutant `letvalpat` (declare the names again) in `every_f32_rounding_rule_is_load_bearing` (`--test f32_bits`, debug).

## Native iteration (guard 6)

**Invariant.** `iter::as_iter` decides a native's iteration by its type: a receiver is found by a `TypeId` downcast
(`channel::receiver_iter`), any other native iterates through `iter_items`, and one with neither is the walker's
"`X` is not iterable" error. It never goes back to `to_items`, which sends a native to `as_iter`; that loop used to
overflow the stack in both engines (`for x in Instant::now()`). A native whose `type_name` is `Receiver` but whose
type is not the receiver no longer matches.

**Pinned by.** `a_for_over_a_native_that_is_not_iterable_is_an_error_not_a_crash` and
`a_receiver_is_iterated_by_type` in `tests/interpreter_fast_paths_test.rs` (one program per native kind constructible
in a test: `Instant`, `Duration`, `Mutex`, `Condvar`, `Sender`, `JoinHandle`; both engines; an error, never a signal; each loop
runs over a generic parameter, which `wj check` does not judge, because a loop over a declared native is stopped by
WJ0210 before the interpreter runs);
mutant `iternative` (send the native back to `to_items`) in `the_native_iteration_gate_notices_the_old_recursion`
(`--test fast_paths`, debug). The by-name half has no mutant: a native named `Receiver` that is not a receiver exists
only behind a crate host.

## References and unboxed parameters (guard 3)

**Invariant.** An unboxed slot never holds a `Value::Ref`; `boxed_ident` (the by-reference `for` form, returns, tails
and assignments that go to the walker) relies on it. Locals keep it by construction. A parameter is boxed when its
body changes it (`param_mutation`); any other parameter is unboxed, and an explicit `&mut w` argument used to reach it
as a reference, which the walker iterates by reference and the closure engine read by value. `&mut w`, and `edit w`
for a parameter the callee leaves alone, are now WJ0218, so the guard is a second line of defense.

**Guard.** `bind_params` (`src/interpreter/resolved/mod.rs`) returns `Ok(false)` for an unboxed parameter whose argument
is a `Value::Ref`, and the call takes the existing deopt to the walker (`fallback.deopt`). The `bound` entry needs no
check: it is taken only when every argument has a static integer width, which a reference does not. Closure
parameters already did this (`call_compiled_closure`: a reference for a plain parameter runs in the walker). Cost: one
tag test, reached only after the integer fast path did not match, so integer calls pay nothing; checked programs
never deopt.

**Pinned by.** `tests/engine_parity/param_ref_deopt.wj` pins the value the loop sees (`--test engine_parity`). Mutant
`refparamdeopt` (no deopt) has no observable program since `edit`: no program the checker accepts reaches the guard.

## Struct identity by name (guard 1)

**Invariant.** The struct-name test (`same_name`) is an early refusal, never a soundness condition. Soundness rests on
checks that hold per value, whatever the struct is called: the field names at their positions, each scalar cell's
exact type (`ty_is`), `uid == 0`, and, for a row view, unique ownership of every element. A value that passes them is
read and stored exactly as the walker does, because the walker's field semantics depend only on the field name and on
the cell's own tag (`retag`, `src/interpreter/eval_stmt.rs`, reads the old cell, never the declaration).

**Why a name collision cannot change output.**

- Two declarations never share a key. `declared_type_key` (`type_keys.rs`) keys a name declared in several modules
  by its module path, and `register.rs` gives every value of a declaration that key as its `rc_name`. The one way to
  share text is a builtin or codec-built struct named like a user struct; it passes the same per-value checks.
- Generic instances (`W<f32>`, `W<f64>`) share a name but hold different cell tags, which `ty_is` compares exactly.
  A non-scalar cell carries no native type and is never read natively.
- Only element 0 of a vector decides `class_of_is`, but no access relies on it. `rows::fill`, `rows::fill_nested`
  and `rows::nested` check every element when a view is built; without a view, `rt::field` and `rt::nested_field`
  look the field up by name in the value they are given, and `bits` fails the unit on a cell of another type, so the
  closures run the statement.

**Sites that must preserve it.** Any change to these must keep the per-value checks, or the name test stops being
redundant:

- `kinds.rs`: `same_name`, `flat_is`, `nested_is`, `shape_is`, `class_of_is` (element 0 only: an entry guard).
- `rows.rs`: `fill`, `fill_nested`, `nested` (every element: name, field names, cell types, `uid`, ownership).
- `rt.rs`: `field`, `field_mut`, `nested_field` (the field by name or by hinted position with its name checked;
  `nested_field` also checks the inner `uid`).
- `osr.rs`: `load_struct` (name, field count, `uid`, then each field name and cell type, per read).

**No mutant.** A `rowname` mutant (drop the struct-name test in `fill`) would survive the parity suites as an
equivalence, which is the point of the invariant, so none is added. If a future change makes such a mutant killable,
one of the per-value checks above was weakened.

**Non-goal.** Comparing names by pointer only (`Rc::ptr_eq`) would save the byte compare that runs when the pointers
differ. It would refuse builtin-named values a view and cost speed, never correctness. It is not pursued unless Ir
counts show the byte compare matters; the `rowview` and `nestview` counters gate any such change.
