---
status: current
last_verified: 6d8565486439
---
# Loop deferral to the function unit (perf-interp-nbody-f64): soundness note

Code: `OsrSite::defer_to_body` in `src/interpreter/resolved/osr.rs`, called first thing in `enter` and `enter_for`
(`src/interpreter/resolved/jit/osr.rs`); the body site is registered with `Reg::set_body_site` in `compile.rs`.

## What it does
A loop inside a function that can run as one unit (`OsrSite::body`) normally compiles as its own loop unit when it
reaches `jit_loop_hot` iterations. A function called many times with few iterations per call (an n-body `advance`) gets
all its loops hot after a few calls, so each loop (and the loops nested in it) is compiled, and then the whole body is
compiled again 256 calls later. The deferral compiles the body only: when a loop becomes hot in a function that has been
called at least 3 times, the function's site is armed (`body.hits = jit_loop_hot`, so its next call tries the unit) and the
loop goes back to cold for another `jit_loop_hot` iterations.

## Why it changes no result
1. Hotness is policy, not meaning. A unit's output does not depend on when it was compiled: `WJ_JIT_LOOP_HOT=0` (every
   unit entered at its first chance) runs the whole corpus against the walker (`eager_machine_code_loops_match_the_walker_on_every_corpus`).
2. Arming the body site only lets `enter_body` run earlier. `enter_body` keeps every check it has (`fnunit` switch,
   `params_alias`, signature guards, exits).
3. Bounded cost, always terminating: each loop site defers at most once (`deferred`), so if the body's unit is refused
   or dead the loop compiles at most `jit_loop_hot` iterations later than before. A dead body site never receives a
   deferral.
4. A function called fewer than 3 times, a loop that already has a unit, a function-unit site itself, and
   `WJ_JIT_LOOP_HOT=0` (the body counter stays 0) never defer.

## Obligations, each a debug-only mutant (`WJ_JIT_MUTANT`), killed by a counter change
| Obligation | Mutant | Killed by |
|---|---|---|
| a function called once keeps its loop compiled where it is hot | `deferearly` | `every_obligation_of_the_deferral_is_load_bearing`: `loopdefer` must stay 0 on `jit_loop_defer_once.wj` |
| a loop defers once | `deferagain` | same test: on `jit_loop_defer_refused.wj` the loop must still be compiled and `loopdefer` is 1 |
| a loop that has a unit keeps it | `deferunit` | same test: `loopdefer` stays 0 on `jit_loop_defer_unit.wj` |

The firing gate's `nofast-loopdefer` switch turns the deferral off (`the_deferral_switch_restores_the_loop_units`).
Parity: `tests/engine_parity/jit_loop_defer*.wj` (NaN, -0.0, infinities, an empty vector, an element shared by two slots,
an index out of bounds after the unit took over) equal the walker at default and eager hotness.
