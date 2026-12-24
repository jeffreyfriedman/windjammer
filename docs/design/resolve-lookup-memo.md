---
status: current
last_verified: 6b7b8818
---
# Resolver lookups solve glob imports per component (`lookup_in_module`)

## The cost

`Collected::lookup_in_module` answers "what does `name` mean in `module`" through the module's items, its explicit
`use` lines and its glob imports. A glob import is resolved by looking up the first segment of its path, then the name
in the module it reaches, which can glob further modules, and so on. A guard-only walk (a stack of the keys being
looked up, so a ring of globs ends) visits a ring of `k` modules that glob each other once per path through it: the
work is factorial in `k`. `wj test --interpret` of a test file with five `use m::*` lines over such modules took
minutes (one trivial test: 195 s), because `visibility::private_uses` looks up every `use` once per module.
Keeping only answers no cycle cut touched does not help: in a full ring every inner answer is cut by an ancestor.

## The rule

For one (name, namespace), the glob imports form a graph: module `m` has an edge to each module its globs reach.
`solve_globs` walks that graph from the asked module with Tarjan's algorithm (iterative) and answers one strongly
connected component at a time, successors first.

- A module whose items or named imports give the name is answered by them alone: they shadow its globs, so its glob
  edges are not followed. It is always a component of its own.
- Every member of a component reaches every other member, so all members see the same glob answer: the union of what
  the component's globs give from outside it (answered components, an enum's variants, an alias's target members).
  Two different definitions in that union stay ambiguous; one definition reached through two globs is one answer.
- When that union is empty, each member's fallback is used, as for a single module: the last external crate glob
  (`use std::collections::*` gives `std::collections::name`), else the implicit child re-exports (ADR-0040, skipped
  with `explicit_only`), else the package's own library name. The component's answer is the union of its members'
  fallbacks. A single module with no glob in the program is exactly the old rule. Two external fallbacks (a ring
  where one member globs `std::collections` and another `std::fmt`) are both answers, from every member; they are
  never an ambiguity, because downstream external answers collapse to one outside path (`found_to_res`).
- Every module the solve visits is computed once, and its answer is kept: the work for a name is linear in the glob
  graph, and later lookups are a map hit. The memo is keyed by name first, so a hit borrows the name.

## Cycles through other names

Finding a module's named imports and glob targets looks other keys up, and those can come back to a key still open
(on the guard). That is a *cut*: it answers empty and records its guard position. Each component of the solve gets
its *cuts*: the positions its members' visits cut at, joined with the cuts of every answer its globs read (answered
components, and any provisional answer). When the component is answered, its cuts are compared with its own slot, the
guard position of its root's key, and the result is recorded with the answer as its *reuse*: when it may be read
again instead of computed. Reuse is never inferred later from a guard position, because a position whose frame has
closed is taken by the next key pushed.

- A module's key is on the guard only while its component is unanswered. When a component is answered, its members'
  keys (and every key pushed after them, all answered too) leave the guard.
- No cut at all (*always*): the answer is the same from any caller. It is filed for good, and a later glob in the same
  solve, or a sibling's `use crate::b::g` back into an answered `b`, reads it instead of a cut.
- Cut only at or above its own slot (*from an empty guard*): it closed a cycle through one of its own keys (a named
  import that comes back to it). Its answer is what a fresh lookup of it computes, and it is filed, marked *cyclic*. A
  caller with keys on the guard may stand on that cycle (the root of `use crate::a::*` where `a` has `use crate::g`):
  from there the cycle is cut at the caller, not at the module. So a cyclic answer is read only from an empty guard;
  any other caller computes it again. That holds inside a solve too: a later glob of the same solve that reaches an
  answered cyclic module visits it again under the guard as it stands, never reads it.
- Cut only below its own slot (*while open*): it leaned on ancestors that are still open, the highest at some
  position. It is kept as *provisional* with its cuts, a lookup that reads it inherits them, and it expires (from the
  memo, and in the solve) when the frame at that highest position closes. It is never filed.
- Cut both below and at or above its own slot (*never*): once its own frames close, no guard state matches the one it
  was computed under. It is not kept, and a later glob of the same solve visits it again.
- A solve reports to its caller only the cuts of its root's component that are below the solve's own frame.
- `link_impls` clears the memo (the only `&mut self` step after collection that can add scopes).

Every answer read from the memo or from earlier in a solve is therefore valid for the guard it is read from, so an
answer does not depend on lookup order. `a_named_import_cycle_through_the_root_answers_the_same_when_the_root_is_looked_up_first`
and `a_named_import_cycle_through_the_root_answers_the_same_when_the_module_is_looked_up_first` pin it for a cycle
through the root: the same program, an empty memo, the two orders, the same answers (the guard walk's).
`a_cyclic_answer_from_earlier_in_a_solve_is_computed_again_by_a_module_on_its_cycle` and
`a_named_import_cycle_behind_globs_answers_every_module_the_same_in_every_lookup_order` pin it for a cycle reached
through two globs of one solve: seven modules, every one of the 5040 lookup orders, each lookup repeated from the memo,
every answer equal to that module's lookup alone.

## The bound

`LookupMemo::computed` counts module visits (lookups computed, not answered from the memo). The unit test
`a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size` resolves a whole program with a full ring of 4 and 8
globbing modules, bounds the work by `8 n^2`, and checks that doubling the ring multiplies it by at most 5 (quadratic is 4). A
guard-only walk is factorial and fails both. The semantics are pinned by `two_globs_into_a_ring_stay_ambiguous_from_every_member`,
`an_item_in_a_ring_member_shadows_its_globs_and_one_def_reached_twice_is_one_answer`,
`a_ring_with_an_external_glob_answers_the_external_path_from_every_member`,
`an_answer_cut_by_a_cycle_is_not_kept_for_other_callers`,
`a_named_import_back_into_an_answered_component_reads_its_answer`,
`a_ring_with_two_external_globs_answers_both_paths_and_is_not_ambiguous` and the four lookup-order tests above.
