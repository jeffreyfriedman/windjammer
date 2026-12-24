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

Finding a module's named imports and glob targets looks other keys up, and those can come back to a key of the solve
in progress. That is a *cut*: it answers empty and records its guard position (`cut_floor`), as before.

- A module's key is on the guard only while its component is unanswered (on the DFS path or the Tarjan stack). When
  a component is answered, its members' keys (and every key pushed after them, all answered too) leave the guard,
  and the answer is published as provisional at the solve's own frame. A later lookup of that module in the same
  solve (a sibling's `use crate::b::g` back into an answered `b`) reads the answer instead of a cut.
- A solve whose cuts all hit its own keys (or keys inside it) is the same from any caller: its answers are kept. A cut
  only ever hits a key still on the DFS path or the Tarjan stack, where a cycle really is in progress.
- A solve cut below its own keys depends on the caller. Its answers are kept as *provisional*, with the cut position;
  a lookup that uses one inherits that position, and provisional answers are dropped when the solve owning that
  position ends.
- `link_impls` clears the memo (the only `&mut self` step after collection that can add scopes).

## The bound

`LookupMemo::computed` counts module visits (lookups computed, not answered from the memo). The unit test
`a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size` resolves a whole program with a full ring of 4 and 8
globbing modules, bounds the work by `8 n^2`, and checks that doubling the ring multiplies it by at most 5 (quadratic is 4). A
guard-only walk is factorial and fails both. The semantics are pinned by `two_globs_into_a_ring_stay_ambiguous_from_every_member`,
`an_item_in_a_ring_member_shadows_its_globs_and_one_def_reached_twice_is_one_answer`,
`a_ring_with_an_external_glob_answers_the_external_path_from_every_member`,
`an_answer_cut_by_a_cycle_is_not_kept_for_other_callers`,
`a_named_import_back_into_an_answered_component_reads_its_answer` and
`a_ring_with_two_external_globs_answers_both_paths_and_is_not_ambiguous`.
