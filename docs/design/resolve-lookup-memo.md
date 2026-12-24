---
status: current
last_verified: 287b6f80
---
# Resolver lookups are solved per component of the keys they read (`lookup_in_module`)

## The cost

`Collected::lookup_in_module` answers "what does `name` mean in `module`" through the module's items, its explicit
`use` lines and its glob imports. A glob import is resolved by looking up the first segment of its path, then the name
in the module it reaches, which can glob further modules, and so on. A guard-only walk (a stack of the keys being
looked up, so a ring of globs ends) visits a ring of `k` modules that glob each other once per path through it: the
work is factorial in `k`. `wj test --interpret` of a test file with five `use m::*` lines over such modules took
minutes (one trivial test: 195 s), because `visibility::private_uses` looks up every `use` once per module.
Keeping only answers no cycle cut touched does not help: in a full ring every inner answer is cut by an ancestor.

## The rule

A *key* is (module, name, namespace). Answering a key reads other keys: the path segments of its named imports
(`use crate::a::g` reads `g` in `a`), the path of each glob import, and the name in every module a glob reaches. Those
reads are the edges of a graph over keys. `Collected::visit` walks it with Tarjan's algorithm, on the stack every
lookup already carries (the guard), and answers one strongly connected component at a time, the components it reads
first. A key whose answer is not final is *open*: it is in a component still being solved.

- **One answer per component.** The answer of a component is a property of the component: it does not depend on the
  key a lookup entered it by, on the order of earlier lookups, or on what else is on the stack. Every member is filed
  together, so any later lookup of any member is a map hit with the same answer.
- **A key that reads no open key is final at once.** That is every key outside a cycle: its answer is what a walk of
  it alone computes, in the order of its `use` lines. Items and named imports shadow globs, so a module that defines
  the name never reads its globs.
- **Settle.** Inside a cycle the lookup rules are evaluated *strictly*: a rule for "nothing found" (fall from named
  imports to globs, from a module's scope to the root's, to an outside path, to the fallback) is applied only to a
  result that read no open key. Otherwise the rule is held back and the key answers nothing for now. Strict
  evaluation only adds answers when the answers it reads grow, so a component has one least fixed point, and
  `Collected::settle` reaches it whatever order the work is done in. A grown answer goes to its glob importers by
  union, with no evaluation (a glob importer's answer includes it); a reader by name is evaluated again.
- **Decide.** The keys still holding a rule back are then decided together against that fixed point: each is
  evaluated with what is empty taken as empty, and no result is taken in before all are computed, so no decision of a
  round sees another. A key that waits only on "no glob finds the name" gets its fallback without an evaluation: the
  last external crate glob (`use std::collections::*` gives `std::collections::name`), else the implicit child
  re-exports (ADR-0040, skipped with `explicit_only`), else the package's own library name. The results are taken in,
  the component settles again, and a decision is made again only when a key it read by name has grown. Rounds repeat
  until one decides nothing.
- **Outside paths stay finite.** For the front of a longer path (`a` in `use a::b`, the target of `use a::*`), an open
  key answers with its program definitions only. A path through an outside answer is a longer outside path, so a
  component that fed its own outside answers back as path fronts would never stop growing (`use a::a`). An outside
  answer read whole (the `g` of `use a::g`) passes through unchanged.
- **Canonical order.** A cyclic component's answers are filed sorted (definitions by id, then outside paths).
- Two different definitions in an answer stay ambiguous; one definition reached twice is one answer. Two external
  fallbacks in a ring (one member globs `std::collections`, another `std::fmt`) are both answers, from every member;
  they are never an ambiguity, because downstream external answers collapse to one outside path (`found_to_res`).
- `link_impls` clears the memo (the only `&mut self` step after collection that can add scopes). The memo is keyed by
  name first, so a hit borrows the name.

## What a cycle answers

A guard walk cuts a cycle at the first key it meets again and answers empty there, so its answer depends on where the
walk entered. The component answer has no entry point. Where the two differ, the component answer is the one a
fixed-point resolver such as rustc gives:

- The root globs `a`, then `b`; `b` defines `g`; `a` has `use crate::g`. Both `g` keys answer `b::g`. (A walk from
  the root also answered the outside path `crate::g`, the cut import.)
- `a` globs `b`, then `f`; `b` has `use crate::a::g` and globs `a`, then `e`; `e` and `f` define `g`. Both answer
  `f::g`: the named import shadows `b`'s globs, so `e::g` never enters. (A walk entered at `b` cut the import, fell
  to the globs and answered `e::g` and `f::g`; entered at `a` it answered `f::g`.)

A program with no import cycle through a name is answered exactly as before.

## The bound

`LookupMemo::computed` counts evaluations of a key. A key outside a cycle is evaluated once. In a component, a key is
evaluated once when visited, once more each time a key it reads by name grows, and once per decision; glob edges
carry answers by union and cost no evaluation. Answers are small (one definition, or the few that make an
ambiguity), so the work for one name is linear in the modules and import lines the lookup reaches, and a full ring of
`n` globbing modules costs `n` evaluations per name. Nothing is computed again for a different entry point or stack.
The lookup recurses once per key on a chain of imports, as the guard walk did.

- `a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size` resolves a whole program with a full ring of 4 and
  8 globbing modules, bounds the work by `8 n^2` (modules times names), and checks that doubling the ring multiplies
  it by at most 5. A guard-only walk is factorial and fails both.
- `a_chain_of_diamonds_with_a_cycle_at_every_level_is_resolved_in_linear_work` looks one name up through 10 and 20
  diamonds, each with a named-import cycle: 2^levels paths, bounded by `16 levels + 16` evaluations, and doubling the
  chain at most doubles the work.

## The pins

- Order: `a_named_import_cycle_through_the_root_answers_the_same_when_the_root_is_looked_up_first`,
  `a_named_import_cycle_through_the_root_answers_the_same_when_the_module_is_looked_up_first`,
  `a_cyclic_answer_from_earlier_in_a_solve_is_computed_again_by_a_module_on_its_cycle`,
  `a_named_import_and_a_glob_of_the_same_module_answer_the_same_from_either_entry`,
  `a_named_import_cycle_behind_globs_answers_every_module_the_same_in_every_lookup_order` (seven modules, every one of
  the 5040 lookup orders, each lookup repeated from the memo) and
  `seeded_programs_answer_every_module_the_same_in_every_lookup_order` (300 generated programs).
- Semantics: `two_globs_into_a_ring_stay_ambiguous_from_every_member`,
  `an_item_in_a_ring_member_shadows_its_globs_and_one_def_reached_twice_is_one_answer`,
  `a_ring_with_an_external_glob_answers_the_external_path_from_every_member`,
  `an_answer_cut_by_a_cycle_is_not_kept_for_other_callers`,
  `a_named_import_back_into_an_answered_component_reads_its_answer` and
  `a_ring_with_two_external_globs_answers_both_paths_and_is_not_ambiguous`.
