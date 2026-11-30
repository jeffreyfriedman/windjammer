---
status: current
last_verified: f4f053b7f26a
---
# Declared-type guards: `let` value patterns and native iteration

Two guards of [interp-declared-type-guards.md](../interp-declared-type-guards.md) decided by a name where the walker
decides by a declaration or a type. Both are fixed; this note says why the fixed forms are observationally the walker.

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
in a test: `Instant`, `Duration`, `Mutex`, `Condvar`, `Sender`, `JoinHandle`; both engines; an error, never a signal);
mutant `iternative` (send the native back to `to_items`) in `the_native_iteration_gate_notices_the_old_recursion`
(`--test fast_paths`, debug). The by-name half has no mutant: a native named `Receiver` that is not a receiver exists
only behind a crate host.
