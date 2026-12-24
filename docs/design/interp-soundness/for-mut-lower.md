---
status: current
last_verified: f1ea6fa67159
---
# Soundness: a writing loop as an index loop (stage 1 of [interp-for-in-mut.md](../interp-for-in-mut.md))

By default (`wj run --for-mut-lower`; `WJ_FOR_MUT_LOWER=0` turns it off) the resolved engine compiles some writing
loops `for p in mut v` (ADR-0049) as

```text
{ let #n = v.len(); let mut #i = 0; while #i < #n { body[p.path := v[#i].path]; #i += 1 } }
```

instead of the write-back loop of [for-in-struct.md](for-in-struct.md). The `while` form is the one the machine-code
loops already compile with row views (`v[i].pos.x`, [f32-rows.md](f32-rows.md), [nested-rows.md](nested-rows.md)),
so the claim to argue is only this: for every accepted loop, the index loop is the same program as the write-back
loop. Code: `lower`, `Scan` and `build` in `src/interpreter/resolved/formut.rs`, called first by `for_stmt` in
`src/interpreter/resolved/forloop.rs`.

## What is accepted

Everything is decided from declarations and the syntax tree, never from a name's spelling or from text.

| Rule | Checked by | Why |
|---|---|---|
| The pattern is one identifier `p` | `lower` | the rewrite replaces `p.path`; a destructuring pattern has no such paths |
| `v` is a local or parameter (an identifier with a slot) whose declared type is `Vec<S>` or a reference to one, `S` a struct with named fields | `lower`, `element_struct`; declared types from `Cx::decl_ty` (parameters, annotated `let`) | `v.len()` and `v[#i]` are the reads the write-back loop makes through the same place routines; a field place (`w.items`) or an undeclared local keeps the write-back loop |
| Each body statement is `p.f.. = e`, `+= e`, `-= e` or `*= e` | `Scan::stmt` | no `let` (nothing shadows `p`, `v` or the hidden names), no nested loop, no `break`, `continue` or `return`, no call, no write to anything but `p`'s fields |
| The target's field path has a declared plain float type (`f32`, `f64`) through `S`'s declaration | `Scan::path_ty`, `field_type`, `plain_float` | float arithmetic stores cannot fail; an integer field can overflow |
| `e` is built from float literals, same-width field paths of `p`, unboxed locals declared with that width, unary `-`, binary `+ - *` | `Scan::float_expr` | `ops::float_binary` never fails for these; an unboxed slot never holds a reference ([declared-type-guards.md](declared-type-guards.md) guard 3), so the local is a float copy that the body cannot change |

## Why the two loops are the same program

The write-back turn (for-in-struct.md, "Write-back") reads the element into `p`, runs the body on the copy, and stores
the whole copy back unless the body failed. The accepted body:

1. **Cannot fail.** Every operation in it is a float `+ - *` on float operands, a field read on a struct of a declared
   shape, or a store into a float field. So "skip the store when the turn fails" never applies, and the failure report
   (which lists `p` among the bindings) is never produced by the loop.
2. **Touches only `p`'s fields.** It cannot name `v` (WJ0202), calls nothing, and writes nothing but `p.path`. So no
   other code observes the element between the turn's start and its end, and "write each field as the turn goes" and
   "write the whole copy at the end" leave the same element.
3. **Reads what it wrote.** A read of `p.f` after `p.f` was assigned sees the new value in both forms (the copy in one,
   the element in the other).
4. **Never exits early.** No `break`, `continue` or `return`; so every turn runs the whole body and then the step. The
   label is kept on the `while`, so a labeled `continue` from an inner loop would still find it (none is accepted).
5. **Reads the length once.** As the write-back loop does; the body cannot change the length anyway.
6. **Writes through shared storage the same way.** `v[#i].a.f = x` is stored by the walker's `assign_to_place`, which
   copies on write through every shared `Rc` on the path, as `Place::write` does for the whole element. Elements built
   from one struct, and one struct held in two fields, stay separate (`for_mut_lower.wj`, "shared").

An empty vector runs no turn in either form; a one-element vector runs one.

## Tests

- Firing gate: `tests/for_mut_lower_test.rs::the_switch_lowers_exactly_the_accepted_loops` holds the exact number of
  index loops (counter `forwbdirect`) per program with the switch on, zero with it off, zero for the refused programs
  (which keep `forwb`); `the_firing_gate_notices_the_disabled_path` (`nofast-forwbdirect`).
- Parity: `tests/engine_parity/for_mut_lower*.wj` (also run by the engine parity corpus with the switch off), and the
  whole parity corpora with the switch on at the default and the eager hotness
  (`with_the_switch_on_*_match_the_walker`).
- Mutants (`each_left_out_rule_changes_a_program`, debug assertions on): `formutwhole` (accept `p = x`),
  `formutshadow` (accept a `let`), `formutnest` (accept a nested loop), `formutexit` (accept `continue`),
  `formutfault` (accept any assignment to a field of `p`), `formutother` (accept a store to another place),
  `formutlocal` (accept a local without a declared float type), `formutbound` (stop one element early). Each changes
  the stdout, stderr or exit code of its program.
