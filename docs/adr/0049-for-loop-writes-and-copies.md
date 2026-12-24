---
status: accepted
last_verified: 79f3a76adbab
---
# ADR-0049: `for` loops: `in mut v` writes the elements, a changed copy is an error

- **Status:** Accepted (2026-11-30)
- **Date:** 2026-11-30
- **Related:** [ADR-0002](0002-local-mutability.md) (explicit `mut`), [ADR-0039](0039-stdlib-one-way.md) (one
  canonical form, no aliases; R010 retired `iter_mut()`), [ADR-0007](0007-target-tiers-conformance.md) (identical
  output on every backend), [ADR-0030](0030-interpreter-rejects-what-rustc-rejects.md) (`wj run` keeps `wj check`'s refusals),
  `docs/spec/statements.md` SPEC-STMT-012 and SPEC-STMT-013

## Context

```windjammer
fn integrate(v: Vec<E>, dt: f32) {
    for mut p in v {
        p.pos.x += p.vel.x * dt
    }
}
```

`wj run` wrote each changed `p` back into `v`. The compiled program passes `v` as `&Vec<E>`, iterates copies and
drops every change. Other shapes went the other way: for a `self` field or a local whose loop variable was written
through, the Rust backend inferred `&mut` iteration and wrote through (an inference now retired), so whether
a loop wrote depended on its shape and on the engine. The same program had two meanings, and the compiled one is the well-known trap of an update loop
that silently does nothing. Owner decision (2026-11-30, final): changing the variable of a by-value loop over struct
values is a compile error, reported identically by `wj check`, `wj run` and `wj build`, with a writing form to use
instead.

## Decision

### The writing form: `for p in mut v`

`for p in mut v { .. }` names each element of `v` in turn; every change to `p` changes that element of `v`.

- `v` is a place: a variable, a field or an element (`mut v`, `mut self.items`, `mut grid[r]`). `mut` before
  anything else (a call, `v.enumerate()`, a range) is a parse error that points to an index loop.
- The variable takes no `mut` of its own. `for mut p in mut v` is a parse error: `p` is the element, not a binding
  that is later reassigned, and two `mut`s for one fact would be two ways to say it.
- `mut v` is a change of `v` in ADR-0002's sense: a local needs `let mut v`, a parameter is inferred `&mut`, a field
  needs a changeable owner (the method is inferred `&mut self`).

**How it compiles.** The parser records the iterable as `&mut v`; the Rust backend emits `for p in &mut v` (the
`iter_mut()` loop: `p: &mut T`, field access through auto-deref, a whole assignment emitted as `*p = ..`), and
ownership inference lends the parameter `&mut Vec<T>`. The interpreter resolves `v` once as a place and writes each
turn's value of `p` back to its element (the existing write-back loop, now selected by the syntax instead of by an
analysis of the body).

**Nested loops over the same list.** Inside `for p in mut v` the whole of `v` is held for writing, so any other use
of `v` in the body (a read, `v.len()`, an inner `for q in v`) is WJ0202, whose help names the index loop:
`for i in 0..v.len() { for j in 0..v.len() { .. v[i] .. v[j] .. } }`. Pairwise updates are index loops; that is
what they are in every language whose compiler checks aliasing, and it keeps the two engines identical.

### Why `in mut v` and not the other candidates

| Candidate | Verdict | Reason |
|---|---|---|
| `for p in mut v` | **chosen** | `mut` sits on the thing that changes (`v`), exactly as ADR-0002 puts it on a `let`. One keyword, no new std name, reads as English. |
| `for mut p in v.each_mut()` | rejected | Brings back `iter_mut()` (retired by R010) under a new name; needs two markers (`mut p` and `_mut`) for one fact; `mut p` would mean "the element" here and "a reassignable copy" everywhere else. |
| index loops only | rejected as the only form | Always correct, and kept as the form for pairwise and counted loops, but the common "update every element" loop should not need `v[i]` on every line. |

### What is an error: WJ0208

`for p in v { body }` where `v` is a place is a loop over copies. If the body changes `p`, the loop is **WJ0208**:

> error[WJ0208]: `p` is a copy of an element of `v`: changing it does not change `v`
> help: to change the elements of `v`, write the loop as `for p in mut v`
> help: to work on a scratch copy, say so: `for mut p in v.clone()`

"Changes `p`" is ADR-0002's definition, decided by the same walk and the same solver facts as WJ0051, so the two
diagnostics can never disagree:

- an assignment to `p`, plain or compound (`p = ..`, `p += ..`);
- an assignment to a field or an element of `p` (`p.pos.x = ..`, `p.hits += 1`, `p.cells[i] = ..`);
- a method that changes its receiver (`p.bump()` where the solver gives `bump` `&mut self`; `p.push(..)` where
  `std/rust_core.wji` declares `&mut self`);
- passing `p` where the callee changes it (the solver lends that parameter `&mut`), or `&mut p`.

A loop over a range or over a value of its own is not affected: `for mut i in 0..n { i += 2 }`,
`for mut p in v.clone()`, `for mut row in load_rows()`. The copy there is the only value there is.

**Numbers follow the same rule.** `for mut x in xs { x *= 2 }` is the same trap with a smaller element; a rule that
depended on the element type would make the reader look up a type to know whether a loop is legal. A scratch number
is written `for mut x in xs.clone()` or `let mut y = x` inside the body.

**Copy spelling.** `.clone()` is the existing copy (WJ0202's help already uses it; `docs/std_surface.toml` has no
`copy()`), so the help names `.clone()`.

### Where it is decided

`src/check/local_mut/` (the ADR-0002 walk, `loop_copy.rs`): it runs in `wj check`, in `wj build` before code
generation (`cli/build.rs`, `report_local_mutability`) and in `wj run` (the check before interpretation), so all three
report the same text. The nested-use rule extends `analyzer::for_in_mutation` (WJ0202), which the compiler and the
interpreter loader already gate on.

### Rejected alternatives

- **Write-through** (keep the interpreter's behavior, make the compiler match it). The caller cannot see that
  `for mut p in v` changes `v`: nothing at the loop says so. It is inconsistent with `let mut e = v[i]; e.x = 1`,
  which changes a copy. And nested loops over the same list would need a mutable and a shared borrow of `v` at once,
  which the compiled backend cannot express without copying the list.
- **Silent copy** (keep the compiled behavior, make the interpreter match it). This is the trap itself: an update
  loop that runs, type-checks and does nothing.

## Consequences

- Programs that relied on `wj run` writing a by-value loop variable back stop with WJ0208 and a one-word fix
  (`in mut`). Sources in this repository were migrated in the same change.
- The interpreter no longer analyzes every loop body for changes to its variable: a plain loop is a plain loop.
- `iter_mut()` stays retired (R010); `for p in mut v` is the one spelling.

## Tests

- `tests/for_loop_writes_test.rs`: the oracle (WJ0208 from `wj check`, `wj run` and `wj build` with the same text,
  the nested-use WJ0202) and the differential (the writing form prints the same output interpreted and compiled).
- `tests/spec/statements/SPEC-STMT-012.wj`, `SPEC-STMT-013.wj`; `tests/diagnostics_oracle/check/for_loop_copy.wj`.
