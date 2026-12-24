---
status: current
last_verified: 1f7aeb686f65
---
# Writing loops in machine code: `for p in mut v` as an index loop over element rows

> **Stage 1 implemented and on by default** (`wj run --for-mut-lower`; `WJ_FOR_MUT_LOWER=0` turns it off;
> `src/interpreter/resolved/formut.rs`, soundness note [interp-soundness/for-mut-lower.md](interp-soundness/for-mut-lower.md)):
> field-path bodies over a local or parameter place whose operations cannot fail; anything else keeps the
> write-back loop. Measured first. How the interpreter should run the writing loop of
> [ADR-0049](../adr/0049-for-loop-writes-and-copies.md) directly, what it buys on the `ecsf32` scaling kernel, and
> what it needs from the resolved engine and the row views. File references are to `7fe0d7554`.

## Summary

- `for p in mut v` runs today through the closure engine's write-back loop (`resolved/forloop.rs::write_back`,
  counter `forwb`): every turn reads element `i` into a struct local, runs the body against that local through
  generic places, and stores the local back. No machine code is involved.
- On `ecsf32` that one loop (in `integrate`) is **67% of cold 1x Ir and about 90% of 10x Ir** (the 10x share estimated from the per-frame cost); the marginal cost per
  frame is **11.74M Ir**. The same program with the loop written as an index `while` (`v[i].pos.x += ..`) runs as a
  machine-code loop over nested row views: **1.42M Ir per frame (-88%)**, cold 1x -61%, 10x -84%.
- ADR-0049 is what makes the direct form cheap to prove sound: inside `for p in mut v` the body cannot name `v`
  (WJ0202), so element `i` has exactly one writer, `p`, and the length cannot change during the loop. The alias
  analysis the old by-value spelling would have needed is now a syntax check.
- **GO** for stage 1: lower a writing loop whose body uses `p` only through field paths to the index form the JIT
  already compiles. Gate: `ecsf32` within 5% of the index-loop Ir at 1x and 10x, every output byte-identical.

## 1. Measurement

Method: release `wj` built from `7fe0d7554` (`cargo build --release --bin wj`, target dir outside the worktree).
Cold callgrind Ir, cache root seeded once from `bench/interp/startup/hello.wj`, a fresh copy of it per run, 2 runs
per number (spread at most 0.45%). Marginal = (10x - 1x) / 450 extra frames; fixed = 1x - 50 x marginal.

Programs (outputs byte-identical, `470052 433010 99500` at 1x, walker and resolved engine alike):

- `mutv`: `bench/interp/scaling/gen/{1x,10x}/ecsf32.wj` as committed (`integrate` is `for p in mut v`).
- `ecsw`: the same file with only `integrate`'s loop written as an index loop:
  `let n = v.len(); let mut i = 0; while i < n { v[i].pos.x += v[i].vel.x * dt; v[i].pos.y += v[i].vel.y * dt; i += 1 }`.

| form | 1x Ir (50 frames) | 10x Ir (500 frames) | marginal Ir/frame | fixed Ir |
|---|---|---|---|---|
| `for p in mut v` (today) | 824.23M | 6,105.19M | 11.74M | 237.4M |
| index `while` (`ecsw`) | 323.11M | 962.26M | **1.42M** | 252.1M |
| change | -61% | -84% | -88% | +6% |

Raw runs: 826,069,733 / 822,394,059; 322,971,697 / 323,254,255; 6,114,621,629 / 6,095,754,619;
962,274,220 / 962,249,268.

Where the writing loop's Ir goes (inclusive, `mutv` 1x profile): the loop closure (`forloop::for_stmt`) 550.9M of
822.4M; inside it the body's field assignments through generic places (`resolved/place.rs` `assign`) 432.1M, of
which place resolution (`resolve_place_in`) 206.9M; the turn's copy-in and store-back (`Place::read`,
`Place::write`, `StructVal::clone_from_ref_in`) are most of the rest. Per entity that is about 11,000 Ir for two
`+=` on nested `f32` fields. `WJ_JIT_DEBUG` shows `forwb` as the only path, `jitrefused 0`, `hoistfail 0`: nothing
is refused, the loop shape simply has no machine-code form.

So removing the copy alone is not enough: about three quarters of the loop is the body's stores through a struct
local. The direct form has to turn `p.pos.x` into the row-view access `v[i].pos.x` already has.

The same split held before ADR-0049 with `for mut p in v` on `e387cbe6f` (marginal 11.75M vs 1.42M per frame,
the step-loop design note on branch `perf-interp-l23-design`; wall time at the long scale 232x node -> 10.6x node for the
index form). The new spelling did not change the cost: it changed only how the loop is selected. The fixed cost of
both forms grew by about 88M Ir between the two commits; that is startup work outside this loop.

Reproduce (`D` a scratch directory holding the two variants, `W` the built `wj`):

```text
export WJ_NO_STALE_WARN=1
seed=$(mktemp -d); WJ_CARGO_TARGET_ROOT=$seed $W run --no-lint bench/interp/startup/hello.wj; rm -rf $seed/runs
for f in $D/mutv/ecsf32-1x.wj $D/ecsw/ecsf32-1x.wj $D/mutv/ecsf32-10x.wj $D/ecsw/ecsf32-10x.wj; do
  for rep in 1 2; do r=$(mktemp -d); cp -R $seed/. $r/
    WJ_CARGO_TARGET_ROOT=$r valgrind --tool=callgrind --callgrind-out-file=/dev/null $W run --no-lint $f 2>&1 >/dev/null \
      | awk '/Collected :/{print $NF}'; rm -rf $r; done; done
WJ_JIT_DEBUG=1 $W run --no-lint $D/mutv/ecsf32-1x.wj   # [fast] / [fallback] counters
```

## 2. The direct form

A writing loop `for p in mut v { body }` is compiled as

```text
let n = len(v)            // once, as write_back reads it today
let mut i = 0
while i < n { body[p.path := v[i].path]; i += 1 }
```

with `v` resolved once to a place (stage 1: a local or a parameter, the `ecsf32` shape), `i` a hidden typed slot,
and every `p.a.b` in the body read and written as `v[i].a.b`. There is no per-turn copy of the element and no
store-back: the stores land in the element's row cell, as the index loop's do. The loop is then an ordinary loop
root for the JIT (`jit/lower.rs`, `Root::Loop`), so N3's nested row views, the f32 cell rules and hoisting apply
unchanged.

**Stage 1 accepts the body only when** every use of `p` is a field path (`p.f`, `p.a.f`) that is read or is the
target of `=` or a compound assignment, and

- `p` is never used whole: not passed to a call, not a method receiver, not assigned (`p = ..`), not captured by a
  closure, not returned, not interpolated;
- the element type has a row-view shape (`jit/rows.rs`, `RowPlan`; at most 64 nested struct fields, as
  `fill_nested` already requires).

Any other body keeps today's write-back loop (same output, same counters). `break`, `continue` and `return` need
nothing: there is no pending store-back to perform.

**Why it is sound.** The write-back loop's observable rules are: the length is read once; element `i` is read when
its turn starts; the turn's last value of `p` becomes element `i`. With ADR-0049 the body cannot name `v` (WJ0202 in
`wj check`, `wj build` and `wj run`), so no statement of the body can read or write element `i` except through `p`,
and nothing can change the length. A call in the body cannot reach `v` either: `v` is held for writing for the whole
loop, and `wj run` refuses the programs `wj check` refuses (ADR-0030). Under those facts "work on a copy, store it
back at the end of the turn" and "work on the element in place" produce the same element after every turn.

One difference remains and must be handled: a turn that **fails** (`Err(Ctl::Err)`) skips the store-back today,
so a field store made earlier in the failing turn is not in `v`, but it is in the direct form. The program stops
either way; what can differ is the failure report, which lists bindings (`attach_slot_locals`). Stage 1 keeps the
report identical by refusing bodies with a fallible operation other than the row access itself (division, indexing
another collection, calls), or by deopting a faulting turn to the walker before the store, whichever the
implementation finds smaller. `ecsf32`'s body has none.

## 3. What it needs

From the resolved engine (`resolved/forloop.rs`):

1. A body scan (`p` used only through field paths; the set above), done once at compile time, next to
   `Interpreter::writing_loop_place`. No call-graph facts: the decision is local syntax, so the walker and the
   closure engine cannot disagree (the failure mode of the retired `loop_var_mutated` scan).
2. The rewrite: either a desugared `while` built in the AST arena (reuses `while_stmt` and every row path as is), or
   a `for_stmt` variant that binds `p` as an alias of `(v's slot, i's slot)` in `Cx` so `p.f` resolves to the row
   path. The desugaring is smaller; the alias keeps spans and error text pointing at `p`. Recommendation: alias, so
   diagnostics keep naming `p` (checked by the existing failure-report tests).
3. Counters: `forwbdirect` (fired) next to `forwb` (kept for the write-back fallback), so the firing gate can tell
   which form ran.

From the JIT and the row views:

4. `Root::Loop` for the rewritten loop: the counter is the hidden slot, its bound the length read at entry.
5. Row access with the index known in bounds (`0 <= i < n`, `n` read at entry, length unchangeable): the bound check
   per access can be dropped once per loop, a small extra on top of the measured bound.
6. Nothing new for nested fields or f32: N3 and the f32 cell rules already cover `v[i].pos.x` (that is the `ecsw`
   number).

Size estimate: 150 to 250 lines in `resolved/forloop.rs` and the place resolver, no change to the JIT lowering
beyond accepting the loop root.

## 4. Tests and mutants

- Parity: `tests/engine_parity/forin_struct*.wj`, `tests/f32_parity/forin_struct.wj` (bits against compiled Rust),
  `tests/engine_parity/loop_mut_scc_order*.wj`, and the scaling outputs at every size, byte-identical.
- Firing: `tests/interpreter_fast_paths_test.rs` asserts `forwbdirect > 0` on `ecsf32` and on `forin_struct.wj`'s
  `step`, and `forwb > 0` on a body that passes `p` to a call.
- Mutants (debug builds): `wbdirectwhole` (accept a body that passes `p` whole: killed by a parity program whose
  callee replaces `p`), `wbdirectfault` (store before a
  failing operation: killed by the failure-report comparison).

## 5. Decision

**GO** for stage 1 (field-path bodies over a local or parameter place). Measured bound on `ecsf32`: marginal
11.74M -> 1.42M Ir per frame, cold 1x 824M -> 323M, 10x 6,105M -> 962M; it is the single largest item left on that
row. Gate: within 5% of the `ecsw` Ir at 1x and 10x, outputs identical at every scaling size, all parity programs
and mutants as above. Stage 2 (field and element places such as `mut self.items` and `mut grid[r]`, method calls on
`p` through the inline-callee path) needs its own measurement on a program that has that shape hot; none of the
scaling kernels does.
