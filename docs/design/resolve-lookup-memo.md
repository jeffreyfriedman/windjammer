---
status: current
last_verified: ccaf21a9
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

A lookup that is not in a cycle is kept as soon as it is done. Lookups that need each other's answers (a strongly
connected set: ring members that glob each other) are answered together, in `lookup_walk.rs`:

1. The first of them to start is the *head*. A lookup that reaches one that is still running is *cut* there: it takes
   the answer assumed for it, at first nothing, and records how far down the stack the cut was.
2. A lookup that was cut below itself waits. The rest of the walk uses its answer, but it is not kept yet. When a lookup
   waits, the ones that finished inside of it depend on whatever it depends on.
3. When the head is done, it is run again with the answers of the last run assumed, until a run gives the answers it
   assumed. For globs that is one run to find the names and one to confirm them. Then the whole cycle is kept at once.

The memo key is (module, name, namespace, `explicit_only`); `explicit_only` flips the ADR-0040 child re-export rule.
`link_impls` clears the memo (the only `&mut self` step after collection that can add scopes).

## Answers that depend on the start

The meaning of a lookup is the answer of a walk of its own, with cuts and nothing kept. For globs that is the settled
answer: a glob only adds names. Three things can take names away again, so that members of one cycle can disagree:

- a path (`use m::x`) that goes through a name of the cycle itself: what it finds hides the globs of its module;
- the first name of a path, which is looked up in the root when its module has nothing. The settled answer is the same
  only when the root's answer needs nothing of the cycle (`root_gives_the_same`);
- an item of a child module, which counts only when nothing else is found (ADR-0040).

When a cycle has one of these, or never settles, its head is walked on its own and only its answer is kept, with the set
of lookups it met. Inside one of those the answer does not hold and is not used.

An answer that holds a definition of the program no longer also holds the name of something outside of it (`use std::fs::*`
names everything, so a ring with such a glob found both or only one, depending on the start). Every caller takes the
definition, and in the generated Rust two globs that both have the name are an error where it is used. The rule holds for
the names on the way too: with `pub mod a` and `pub use outer::a` in one module, `a::f` is looked for in the program's
`a` only. This is the only difference from a resolver that keeps nothing and answers with both.

## The limit

A ring of `n` has on the order of `n!` paths, so a walk on its own remembers its answers too (`lookup_alone.rs`). Such an
answer depends on what is running, but only on the lookups it reached: it holds again when the ones it was cut at are
running and none of those it went through is. That leaves at most one answer for each set of running lookups, `2^n` and
not `n!`. In a wide search of random programs of up to seven modules none reached the limit below.

A larger ring can still take more, so the walk may run `ALONE_LIMIT` lookups. Past that the settled answer of the cycle is
kept for all its members. The two are the same when only one definition of the name is in reach and no module path goes
through the cycle. Otherwise a name that depended on the start now has the settled answer.

## The bound

`LookupMemo::computed` counts lookups computed (not answered from the memo). The tests in `lookup_walk.rs`:

- `a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size`: 29 lookups for a ring of 7 (the bound is 8 a
  module). Keeping only the head of a cycle takes 79, keeping nothing 1921.
- `a_name_that_depends_on_where_its_lookup_starts_is_bounded_too`: a ring of 16 with a named import through it, and one
  with a child item.
- `shared_answers_are_the_answers_of_a_walk_on_its_own`: random programs, some with `std` imports, every name in every
  module, against a walk with nothing kept and against the opposite order of asking.
- `programs_that_once_had_another_answer_when_answers_were_shared`: four programs that this search found.
