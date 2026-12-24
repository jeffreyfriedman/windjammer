---
status: current
last_verified: 6b7b8818
---
# Resolver lookups keep their answers (`lookup_in_module`)

## The cost

`Collected::lookup_in_module` answers "what does `name` mean in `module`" through the module's items, its explicit
`use` lines and its glob imports. A glob import is resolved by looking up the first segment of its path, which can be a
glob import of another module, and so on. The walk is cycle-guarded by a stack of the keys being looked up (so a ring
of globs ends) but nothing was kept: every path through a ring of `k` modules that glob each other was walked again.
`wj test --interpret` of a test file with five `use m::*` lines over such modules took minutes (one trivial test:
195 s on the PC), because `visibility::private_uses` looks up every `use` once per module.

## The rule

The answer of a lookup is kept when it does not depend on where the walk started.

- A lookup that hits a key already on the stack is a *cut*. The cut records the stack position it hit (`cut_floor`).
- When a lookup finishes, its answer is kept if every cut inside it hit its own key or one above it on the stack
  (position at or above its own). Such an answer is the same from any caller. If a cut reached below it, the answer
  was shortened by an outer lookup and is not kept; the cut position is passed up to the caller.
- The memo key is (module, name, namespace, `explicit_only`); `explicit_only` flips the ADR-0040 child re-export rule.
- `link_impls` clears the memo (the only `&mut self` step after collection that can add scopes).

A kept answer is the complete one, so an answer that used to be shortened by a cut from some other path can now be
longer. No answer is shorter than before.

## The bound

`LookupMemo::computed` counts lookups computed (not answered from the memo). The unit test
`a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size` bounds it by the size of the ring, not the wall clock,
and fails when answers are no longer kept.
