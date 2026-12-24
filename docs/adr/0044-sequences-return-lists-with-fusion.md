---
status: accepted
last_verified: 2feb4f13b1de
---
# ADR-0044: Sequence methods return lists; `.lazy()` opts in; fusion ships with them

- **Status:** Accepted (2026-11-30)
- **Date:** 2026-11-30
- **Related:** amends [ADR-0039](0039-stdlib-one-way.md) (replaces decision A and the lazy-return half of decision H,
  the `seq`, `Iter`, `string`, `HashMap` and `HashSet` rows of the canonical surface, and adds removal rows R108-R109);
  [ADR-0030](0030-interpreter-rejects-what-rustc-rejects.md) (interpreter == compiled),
  [ADR-0041](0041-printing-print-and-write.md) (the edition guard this migration rides on),
  [ADR-0021](0021-effects-and-capabilities.md) (the effect facts fusion of `let` bindings reads),
  `docs/std_surface.toml`

## Context

ADR-0039 decision A made every multi-value method return a lazy `Iter`, with `.collect()` as the one way to a list.
Its cost is the forgotten `.collect()`: the most frequent agent failure in the stdlib pilots, and a whole diagnostic
(WJ0035, decision H) exists only to repair it. A newcomer reads `let words = line.split(" ")` as a list, indexes it,
asks for its `len()`, and passes it to a function that takes a list. Lists by default remove that class of error at
the source instead of diagnosing it afterwards.

The owner's condition was that performance must not suffer. A census and an interpreter measurement (2026-11-30)
answer what list-by-default costs, with and without fusion. The census scanned about 570k lines of Windjammer in
6,200 files (the compiler repository, the game engine, the ecosystem packages and agent benchmark solutions) and
found 1,482 multi-value chains:

| class | chains |
|---|---|
| already end in `.collect()` | 587 |
| consumed by `for x in <chain>` | 611 (537 of them `for x in <source>`, such as `s.split(..)` or `m.values()`) |
| end in a reducer or early-exit consumer | 174 |
| stored, passed or returned lazily | 110 |
| one step before the consumer / two / three or more | 80% / 17% / 3% |
| early exit (`take`, `find`, `position`, `next`, `any`, `for` with `break`) | 188 |
| infinite source outside the interpreter's own test corpus | 0 |
| `for`/reducer chains whose closures have no effects | 780 of 785 |

The 5 chains with effects are tests that check effect order on purpose; no hot-path chain has effects.

The measurement ran the interpreter with every adaptor step drained into a list at the step that made it
(list-by-default with no fusion at all), 5 runs per cell, outputs identical in both modes:

| workload | CPU | allocations | bytes |
|---|---|---|---|
| text: `lines` then `split`, `map`, `filter`, `count` (10 MB) | +4% | +7.9% | +17% |
| word count (`for` over `split_whitespace().map().filter()`, `sum`, `count`) | +6% | 0% | +9% |
| CSV parse (`lines().skip().filter().map().filter().collect()`, 4 aggregates) | +1% | +4.8% | +17% (peak memory +42%) |
| per-frame game shapes (3,000 frames) | +4% | +0.4% | +16% |
| early exit (`lines().skip().map().take(5)`, `lines().map().position()`) | **+76%** | **+71%** | **+85%** |
| number pipeline (`map().filter().map().sum()` over 1k ints) | too short to time | **+64%** | **20x** |
| infinite source (`(s..).map().filter().take(4)`) | does not finish | | |

The interpreter already builds a buffer for every source (`split`, `lines`, `keys`, ...), so these numbers understate
compiled code, where `for p in s.split(",")` allocates nothing today and would allocate one list per loop without
fusion.

Unfused, list-by-default is cheap for typical code and expensive in exactly two shapes: early exit and multi-step
number pipelines. Both are chains that end in a loop or a consumer, which is what fusion covers. So the three parts
ship together: list returns, `.lazy()`, and fusion. List returns never ship without fusion.

## Decision

Sequence methods return lists. A chain of them, read left to right, is evaluated one element at a time, and the
compiler and the interpreter build no list the program cannot observe. `.lazy()` gives a lazy sequence for the cases
that need one: unbounded sources, `next()`, `peek()`, and sequences passed around before they are consumed.

### Surface

**Methods that return a list.** Every method that ADR-0039 typed `-> Iter<T>` now returns `Vec<T>`:

- adapters on any sequence: `map`, `filter`, `filter_map`, `flat_map`, `flatten`, `enumerate`, `zip`, `chain`,
  `take`, `skip`, `take_while`, `skip_while`, `step_by`, `scan`, `rev`;
- string sources: `split`, `splitn`, `rsplit`, `split_whitespace`, `lines`, `chars`, `char_indices`, `bytes`,
  `matches`;
- map sources: `keys`, `values`;
- set operations: `union`, `intersection`, `difference`, `symmetric_difference` (a list; a set is
  `let s: HashSet<T> = a.union(b).collect()`).

The methods that already returned a collection (`sorted*`, `unique*`, `chunk_by`, `intersperse`, `partition`,
`group_by`, `count_by`, `tally`) are unchanged. A range `a..b` is still a range; `(0..n).map(f)` is a list.

**`.lazy()`.** `xs.lazy() -> Iter<T>` is a new `seq` method on every sequence (lists, `VecDeque`, sets, map pairs,
ranges, and any list-returning chain). On a chain it is a step like the others: `s.lines().lazy()` iterates the lines
without building their list. An `Iter<T>` has:

- the same adapters as a list, each returning `Iter<T>` (a lazy chain stays lazy);
- the lazy-only methods: `next`, `peek`, `next_if`, `peekable`, `cycle`, `nth`, `count`;
- every consumer a list has (`sum`, `product`, `fold`, `min`, `max`, `min_by_key`, `max_by_key`, `min_by`, `max_by`,
  `any`, `all`, `find`, `position`, `first`, `last`, `join`, `sum_by`).

The type keeps the name `Iter<T>`; nothing else in the surface returns one.

**Back to a list: `.collect()`.** One way: `it.collect()` turns an `Iter` into a list, or into the annotated target
(`HashSet`, `HashMap` from pairs, `string`, `Result<Vec<T>, E>`) by ADR-0039 decision H's target rule, unchanged.
On a list, `.collect()` is only for a target other than `Vec<T>`; `xs.map(f).collect()` into a list is a removed form
(R108), because the list is already there. `count()` is lazy-only: on a list the size is `len()` (R109).

**`for x in <chain>`.** Iterates the chain's elements in order. When the chain returns a list, the loop is fused (no
list is built). `for x in xs.lazy().map(f)` iterates the lazy chain and is equivalent. `for (i, x) in xs.enumerate()`
and `for (k, v) in m` are unchanged.

### Evaluation order: one element at a time

This is the defined semantics of every chain, lazy or not, and it is what makes fusion legal without any analysis
for the common shapes.

1. A **chain** is one expression: a receiver followed by one or more sequence steps. Its closures run element by
   element, in source order: element 0 passes through every step (and the consumer or loop body) before element 1
   enters the first step.
2. A **consumer** that has its answer stops the chain. `xs.map(f).find(g)` runs `f` and `g` on elements up to and
   including the first match and on no element after it. `any`, `all`, `find`, `position`, `first`, `nth`, `take`,
   `take_while`, and `break` or `return` in a `for` body stop the same way. A closure that would panic on a later
   element does not run, so it does not panic.
3. A chain whose value is needed as a list (bound by `let`, passed, returned, stored, printed, indexed) is built at
   that point: every element passes through every step before the next statement runs.
4. The receiver is read as it was when the chain started. A loop body that changes the receiver does not change the
   elements the loop sees (the implementation copies the receiver in that case).

This is the order lazy chains have today, so every existing chain keeps its output, including the 5 effect-order
tests the census found. The alternative, "each step runs over all elements before the next step" (stage at a time),
was rejected: it is what an unfused list implementation does, it changes the output of those 5 tests, it makes an
early exit run every closure on every element (+76% CPU in the measurement), it never finishes on an unbounded
source, and it would make fusion legal only after an effect and panic analysis of every closure. With rule 1 and
rule 2 as the semantics, fusing a chain into its loop or consumer is not an optimization that has to be proven safe;
it is the definition, and materializing intermediate lists is simply never done.

### Fusion contract

Both engines must fuse these shapes. "Fused" means, observably: no intermediate list is allocated, the output is the
same, and the closures run in the same order and the same number of times as rules 1-4 define.

| # | Shape | Example | Condition |
|---|---|---|---|
| F1 | a chain consumed by `for` | `for w in line.split(" ").map(normalize) { .. }` | none |
| F2 | a chain consumed by a reducer or early-exit consumer: `len`, `is_empty`, `sum`, `sum_by`, `product`, `fold`, `min`, `max`, `min_by_key`, `max_by_key`, `min_by`, `max_by`, `any`, `all`, `find`, `position`, `first`, `last`, `contains`, `join`, `get`, `[i]`, `.collect()` into a non-list target | `xs.map(f).filter(g).sum()`, `enemies.filter(p).len()` | none |
| F3 | a chain bound by `let` whose binding is used exactly once, in the same function, not inside a loop or closure the `let` is outside of, by an F1 or F2 use | `let ys = xs.map(f); for y in ys { .. }` | the chain's closures are quiet (below) |
| F4 | `.lazy()` on a chain | `s.lines().lazy()` | none |
| F5 | a source step (`split`, `lines`, `chars`, `keys`, `values`, set operations) as the first step of an F1-F4 chain | `for c in s.chars() { .. }` | none |

F3 has a condition because rule 3 builds the list at the `let`, before the statements between the `let` and its use.
Fusing moves the chain's closures past those statements and interleaves them with the use. That is unobservable only
when the closures are **quiet**: by the effect facts of ADR-0021 they perform no I/O, change no captured or global
state, and contain no operation that can stop the program (indexing, `unwrap`-style extraction, `?`, integer
division or remainder by a non-constant, a call to a function not itself quiet). The census found 780 of 785
`for`/reducer chains with no effects; quietness is the stricter test, and an F3 candidate that fails it is built as a
list, with the same output.

**Outside the contract.** Every other shape builds the chain's value as one list, following rules 1-4, and allocates
nothing else: a chain never builds a list per step, in either engine, fused or not. Fusion never changes output;
when an engine cannot fuse a shape, it allocates.

**Unbounded sources.** `a..` and `cycle` are unbounded. A chain from an unbounded source is fine in F1 (a loop that
must `break`), in F2 with an early-exit consumer, after `take`, `take_while` or a `zip` with a bounded sequence, and
behind `.lazy()`. Anywhere it would be built as a whole list, or consumed by a reducer that needs every element
(`len`, `sum`, `fold`, `last`, `max`, ...), it is the compile error WJ0205 below.

### One contract, two engines

The checker classifies every chain (F1-F5, built, or WJ0205) once, in the shared front end, and records the
classification on the expression. The interpreter and the Rust lowering both read that record; neither re-derives it.

- **Compiled:** a fused chain lowers to one Rust iterator chain ending in the loop or the consumer; only a built chain
  ends in `collect::<Vec<_>>()`. F3 inlines the binding at its use. Rule 4 is a borrow the Rust compiler already
  enforces; where the body changes the receiver, the lowering iterates a copy.
- **Interpreter:** a fused chain is a pull pipeline over the receiver; sources yield elements without filling a buffer
  in fused position (today the interpreter buffers every source, which this change removes); a built chain fills one
  list by pulling.

Engine parity is a gate (P2 below), not a hope: the same programs, with closures that print, run in both engines with
identical output.

### Performance budget

A list-returning chain in a fused shape costs the same as the same chain written with `.lazy()` today:

- **allocations and bytes: equal** to the `.lazy()` spelling, exactly, on every gate workload (allocation counts are
  deterministic, so the budget is zero);
- **CPU: within 3%** of the `.lazy()` spelling (median of 7 interleaved runs on the benchmark runner). The unfused
  measurement cost 1-6% on typical workloads and 76% on early exit, so a 3% budget fails decisively on any lost fusion
  of the shapes that matter, while staying above the run-to-run noise of a quiet runner.

## Canonical surface: rows that change

These replace the rows of ADR-0039's canonical surface snapshot; `docs/std_surface.toml` changes in the
implementation commit, not here.

| type | name | new signature | new summary |
|---|---|---|---|
| seq | `map`, `filter`, `filter_map`, `flat_map`, `flatten`, `zip`, `chain`, `take`, `skip`, `take_while`, `skip_while`, `step_by`, `scan`, `rev` | `xs.map(\|x\| expr) -> Vec<U>` (each as before, returning `Vec`) | as before; a list |
| seq | `enumerate` | `xs.enumerate() -> Vec<(int, T)>` | pairs (index, element); `for (i, x) in xs.enumerate()` builds no list |
| seq | `lazy` (new) | `xs.lazy() -> Iter<T>` | a lazy sequence over xs or a chain: for unbounded sources, `next()`, `peek()`, or passing a sequence on before consuming it; `.collect()` makes it a list |
| seq | `collect` | `it.collect() -> Vec<T>` | an Iter into a list, or any sequence into the annotated target: `let s: HashSet<int> = xs.collect()` (also HashMap from pairs, string, `Result<Vec<T>, E>`); never list to list |
| seq | `peekable` | moves to `Iter`: `it.peekable() -> Iter<T>` | an Iter that can also `peek()` |
| seq | `nth` | moves to `Iter`: `it.nth(i: int) -> T?` | the element at position i of an Iter (on a list: `get(i)`) |
| seq | `count` | moves to `Iter`: `it.count() -> int` | number of elements an Iter yields (on a list: `len()`) |
| literal | `a..b` | unchanged | an integer range; `(0..n).map(f)` is a list; `(0..).lazy()` is unbounded |
| string | `split`, `splitn`, `rsplit`, `split_whitespace`, `lines`, `matches` | `s.split(sep) -> Vec<string>` (each) | the pieces as a list: `let parts = s.split(",")`; `for p in s.split(",")` builds no list |
| string | `chars`, `char_indices`, `bytes` | `-> Vec<char>`, `-> Vec<(int, char)>`, `-> Vec<u8>` | as before; a list |
| HashMap | `keys`, `values` | `m.keys() -> Vec<K>`, `m.values() -> Vec<V>` | as before (order unspecified); a list |
| HashSet | `union`, `intersection`, `difference`, `symmetric_difference` | `a.union(b) -> Vec<T>` (each) | as before; a list (a set: `let s: HashSet<T> = a.union(b).collect()`) |
| Iter | `next`, `peek`, `next_if`, `cycle` | unchanged | reached through `.lazy()` |

`docs/std_surface.toml`, as it will read:

| line today | row after the change |
|---|---|
| 72-74 (header comment) | `Adapters (map, filter, ...) and multi-value sources return a list; a chain consumed by for or a consumer builds no list (ADR-0044). .lazy() gives an Iter.` |
| 80 | `{ type = "seq", name = "map", sig = "xs.map(\|x\| expr) -> Vec<U>", summary = "transform each element" }` (rows 81-94 likewise, `-> Vec<..>`) |
| new | `{ type = "seq", name = "lazy", sig = "xs.lazy() -> Iter<T>", summary = "a lazy sequence: unbounded sources, next(), peek(); .collect() makes a list" }` |
| 79 | `{ type = "Iter", name = "count", sig = "it.count() -> int", summary = "number of elements an Iter yields (on a list: len())" }` |
| 125 | `{ type = "seq", name = "collect", sig = "it.collect() -> Vec<T>", summary = "an Iter into a list, or a sequence into the annotated target (HashSet, HashMap from pairs, string, Result<Vec<T>, E>)" }` |
| 126, 127 | `type = "Iter"` for `peekable` and `nth` |
| 169 (comment) | `Iter (what .lazy() returns)` |
| 193-203 | `sig = "s.split(sep) -> Vec<string>"` and likewise for each string source |
| 308, 309 | `sig = "m.keys() -> Vec<K>"`, `sig = "m.values() -> Vec<V>"` |
| 323-326 | `sig = "a.union(b) -> Vec<T>"` and likewise |
| removed (new) | `R108`: `.collect()` producing a `Vec` from a list chain, replacement: nothing, `fix = "typed"` |
| removed (new) | `R109`: `.count()` on a list, replacement: `.len()`, `fix = "typed"` |

R103-R107 are taken by ADR-0041, so these are R108 and R109.

## Migration: `wj fix`

The change rides on ADR-0041's edition guard: a package below edition `2026` does not build until `wj fix` has
migrated it, so no program changes behavior silently. The rewrites use the checker's types of the old program
(where the chain is an `Iter`) and are machine-applicable unless stated.

| Old code | Detected by | Rewrite |
|---|---|---|
| `xs.map(f).collect()` into a list, `s.split(",").collect()` | the target of `.collect()` is `Vec<T>` and the receiver is a list in the new surface | delete `.collect()` (R108) |
| `s.split(",").count()`, `xs.filter(p).count()` | `.count()` on a receiver that is a list in the new surface | `.len()` (R109) |
| a stored or passed chain used as an Iter: `let it = s.chars(); while let Some(c) = it.next()`, a parameter or return of type `Iter<T>` | the binding, argument or return value reaches an Iter-only method or an `Iter<T>` slot | insert `.lazy()` after the source step: `let mut it = s.chars().lazy()` |
| an unbounded chain (`(s..).map(f)`, `xs.lazy().cycle()`) bound or passed before an early exit | the chain is unbounded and reaches a built position | insert `.lazy()` after the receiver |
| a `let`-bound chain whose closures are not quiet and whose binding is consumed later | old type `Iter` at a `let`, closures with effects, statements between the `let` and the first use | insert `.lazy()`, which keeps the old order exactly (rule 3 would move the effects to the `let`) |
| a `let`-bound chain consumed by an early exit over a large source | old type `Iter` at a `let`, single use by F2 | none needed when quiet (F3 fuses it); otherwise the row above |

Every rewrite preserves output, which the differential gate M1 checks over the corpora. After migration, the census's
587 `.collect()` chains lose their `.collect()` (or keep it for a non-list target), and its 110 stored chains are the
only candidates for `.lazy()`.

## Diagnostics

The next free codes are WJ0204 and up (WJ0203 is the trait-receiver error of ADR-0043). ADR-0041's edition error was
written as WJ0203 before that code was assigned and takes WJ0204; this ADR uses WJ0205 and WJ0206.

| Code | When | Message | Fix |
|---|---|---|---|
| WJ0205 (new) | an unbounded chain is built as a list or consumed by a reducer that needs every element | this sequence never ends, so it cannot become a list; add `take(n)` or use `.lazy()` | `.lazy()` after the receiver when the value later reaches an early exit; otherwise none |
| WJ0206 (new) | a list reaches a place only an `Iter` can fill (`next`, `peek`, `next_if`, `cycle`, an `Iter<T>` parameter or return) | `next` needs a lazy sequence; this is a list | `.lazy()` after the source step |
| WJ0180 | R108, R109 | the removed-form message of ADR-0039 | machine-applicable, from the removal rows |
| WJ0035 | narrowed: its list-only cases ("forgot `.collect()`") become unreachable for the std sources, and it stays for an `Iter` that the program made with `.lazy()` and then indexes or asks for `len()` | as ADR-0039 | `.collect()` |

All four are reported by the shared front end, so `wj check`, `wj run --interpret` and `wj build` give the same code,
span and fix.

## Test plan

Every gate lists the mutation that must make it fail; a gate that has not been seen to fail does not count.

| # | Gate | What it proves | Mutation that must fail it |
|---|---|---|---|
| A1 | Allocation-count test, compiled: each F1-F5 shape (and each with an early exit) is built with a counting global allocator; its allocation count must equal the `.lazy()` spelling of the same program | no intermediate list in compiled code | lower F1 as `collect::<Vec<_>>()` then iterate; drop the F3 inlining |
| A2 | Allocation-count test, interpreter: the same programs under the interpreter's allocation counter; counts equal the `.lazy()` spelling | no intermediate list in the interpreter | drain each adaptor into a list at its step (the measurement switch); buffer `split` in F5 position |
| P1 | Order test: spec cases whose closures and loop bodies print, covering rules 1-4 (interleaving, early exit stops later closures, a later panicking closure does not run, built-at-`let` order, a body that changes the receiver), with expected output written by hand | the semantics | evaluate stage at a time; let `find` run `map` on every element |
| P2 | Differential parity: P1, the census's 5 effect-order tests, and the gate workloads run in the interpreter and compiled with identical stdout, stderr and exit status | one contract, two engines | fuse F3 without the quiet check in one engine only |
| P3 | Quiet-check test: F3 candidates with a print, a captured mutation, an index, a `?`, a non-constant division and a non-quiet call are built, not fused (A1/A2 counts show one list) and print in rule-3 order | F3 never changes output | treat indexing as quiet |
| R1 | Benchmark ratchet `bench/seq_fusion/`: the measured workloads (text fields, word count, CSV parse, per-frame game shapes, early exit, number pipeline, unbounded source) in two spellings, list-default and `.lazy()`; allocation counts and bytes equal, CPU within 3% (median of 7 interleaved runs) | the performance budget | remove early-exit fusion (early exit regresses by about 76%); disable F2 for `sum` (the number pipeline's bytes grow 20x) |
| D1 | Diagnostics oracle `tests/diagnostics_oracle/check/seq_lists/`: WJ0205, WJ0206, R108, R109, with spans and fix edits, identical from `wj check`, `wj run --interpret`, `wj build` | diagnostics and fixes | give WJ0205 a fix when no early exit follows |
| M1 | Migration differential: every `examples/verified` program and `tests/spec` case runs with the previous toolchain before `wj fix` and with the new build after it, byte-identical output; `fix(fix(x)) == fix(x)` | the migration preserves behavior | skip the `.lazy()` rewrite for an effectful `let` chain |
| S1 | Surface gates of ADR-0039 (`tests/std_surface_test.rs`, agent index, agent sheet, book fences): the rows above, R108/R109 counts at 0 outside `docs/adr/` and the oracle fixtures | one description of the surface | leave `map -> Iter<U>` in the agent index |

## Implementation order

1. Checker: chain classification (F1-F5, built, unbounded), quietness from the effect facts, WJ0205, WJ0206; A1, A2,
   P1, P3 written first and failing.
2. Interpreter pull pipeline and unbuffered sources; Rust lowering of fused and built chains; P2, R1.
3. Surface switch in `docs/std_surface.toml`, R108/R109, `wj fix` rewrites, D1, M1, S1; corpora migrated in the same
   change. The surface switch lands only together with step 2: list returns never ship without fusion.

## Consequences

- `let parts = s.split(",")` is a list. Indexing it, `len()`, passing it to a list parameter all work; the
  forgotten-`.collect()` failure is gone, and WJ0035 shrinks to the `.lazy()` case.
- Chains keep today's evaluation order, so existing programs keep their output; the order is now the documented
  semantics of every chain, lazy or not.
- A chain in a loop or ending in a consumer costs what the lazy chain costs today, enforced by A1, A2 and R1. A chain
  bound by `let` and used several times builds one list, as a list should.
- `.collect()` into a list, `.count()` on a list, `peekable`/`nth` on a list and unbounded chains without `.lazy()`
  become compile errors with one-edit fixes.
- The interpreter stops buffering string and map sources in fused position, which also speeds up the
  `for x in s.split(..)` loops that dominate the census.
