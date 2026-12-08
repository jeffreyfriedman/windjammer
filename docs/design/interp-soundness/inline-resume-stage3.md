---
status: proposal
last_verified: 3acf96f1a
---
# Stage 3: resume inside an inlined step call (build plan on current trunk)

> **Proposal: design only, nothing built.** The mechanism is the approved resume ticket of
> [inline-exit.md](inline-exit.md) (sections 3 and 4). This note says what is left on `3acf96f1a`, what must stay
> exact, how it is proved and what it may cost. "Stage 3" is the step-loop plan's name, used by the error message; it
> covers stages 2 to 5 of inline-exit.md section 7.

## 1. Problem

With `WJ_JIT_INLINE_STEP=1`, an exit inside an inlined call can only resume at the call statement. Once the callee has
stored, running the call again would repeat the store, so the run stops with `internal: ... machine code left an
inlined call after it changed state`. 13 corpus programs stop this way, so the step inline cannot be the default. It
is worth having: nbody goes from 5.9x node to 1.08x and nbodyf32 from 2.6x to 1.24x (100x, steady time, `39cea1059`).

| the walker | programs (`tests/engine_parity/`) | count |
|---|---|---|
| panics: the exit is a real trap after a store | `step_inline_trap_after`, `jit_fnunit_trap_glue`, `jit_fnunit_trap_loop2`, `jit_fnunit_trap_oob`, `jit_loop_defer_trap`, `step_inline_shadow_trap_locals` | 6 |
| finishes: the exit is a helper handing back to the closures | `jit_fnunit_alias`, `jit_hoist_scalar_store`, `step_inline_shadow_loop`, `step_inline_shadow_passb`, `step_inline_shadow_reach`, `step_inline_shadow_stale`, `step_inline_shadow_two_live` | 7 |

The ticket is expected to fix all 13, since both kinds are one mechanism. That is a claim until gate 1 shows it.

## 2. Approach

The exit records a ticket; the caller resumes at the call statement; `Site::call` takes the ticket, builds the
callee's frame from it without evaluating an argument, and the callee's body resumes at the exiting statement.

State on `3acf96f1a`:

| piece | state |
|---|---|
| callee variables stored to the spill buffer where defined (`shadow.rs`) | built |
| `CalleeExit { spills, names }` on each exit | built, not consumed |
| stack check before a unit with a step inline (`stepinl`) | built (`jit/osr.rs`, mutant `stepinlnoroom`) |
| callee part of the statement path (`new_exit` still cuts it off) | **missing** |
| parameter table, struct `let`s rebuilt from their field spills, call identity | **missing** |
| ticket built in `execute`, consumed in `Site::call` and the body hook, three release-mode checks | **missing** |
| mutated scalar parameter aliased to the caller's variable (today copy-in, copy-out, which an exit loses) | **missing** |
| `dirty`, `note_commit`, `poison_if` removed | last |

Build order: path and parameter table (no behaviour change), then ticket and resume, then aliasing, then removal of the
poison. Each step is one commit.

Added since inline-exit.md was written, to check before the ticket code:
- **Pure helpers are now inlined by default (S1).** An exit inside a helper inlined inside a step callee must resume at
  the callee's statement, and the helper's variables must stay out of the ticket. Not verified: whether a step callee's
  call reaches S1 at all (`inline_step.rs` says any call refuses).
- **Early `return`** (`inl_return`): a `return` run by the closures after the resume must end the callee only.
- **Expression arguments** are values: they come from the buffer and are never evaluated again.

## 3. What must stay bit-exact

The reference is the tree walker, which the compiled-code parity suites tie to `wj run` without `--interpret`. This
stage changes only the interpreter. On every path through a resume:

- stdout, stderr and exit status, including panic message, location, backtrace and the failing frame's printed locals
  (also a local that is never read again);
- each store, push and print happens once, in walker order; argument expressions are evaluated once;
- every integer keeps its declared width and overflow behaviour; `f64` keeps its bits; `f32` (held as `f64` bits in
  machine code) comes back as `f32`, NaN payload included;
- a mutated parameter is the caller's place: the caller sees each write, once;
- the recursion limit trips at the same depth.

## 4. Gates and mutants

1. Corpus with the switch on equals the walker and equals switch off, as a per-program list at default and eager
   hotness, with no skip list and no `after it changed state`. `corpus_parity` gains the switch-on axis.
2. Compiled-code parity, `engine_parity`, `fast_paths`, `jit_inline_step` green; the loud-failure test becomes a parity
   test.
3. Counter `inlresume` non-zero on all 13 programs, zero on nbody; `nofast-inlresume` brings back today's error.
4. Mutants killed by **program output** with the shadow check off: `inlrestart`, `inlnospill`, `inlreeval`,
   `inlplacenone`, `inlplacetwice` (inline-exit.md section 4), and the stage-1 `dropstore`, `reuseslot`, `dropkeptb`
   (its section 8 requires this before the slots are read). `inlticketkeep` is killed by the internal error.
5. New programs: the resume matrix, place and defer programs of inline-exit.md, plus one each for a helper inlined
   inside a step callee (mutant `inlpurepath`: the exit takes the helper's scope for the callee's) and an early
   `return` after a resume (mutant `inlresumeret`: the return also ends the caller).

## 5. Performance budget

Instruction counts are callgrind at 1x, marginal per step; times are steady, median of 3, interleaved with the base.
Base is the parent commit of the build.

| kernel | switch off (default) | switch on |
|---|---|---|
| nbody | Ir within 0.5% | Ir at most +3%; at 100x at most 1.15x node (was 1.08x) |
| nbodyf32 | Ir within 0.5% | Ir at most +3%; at 100x at most 1.30x node (was 1.24x) |
| ecsf32 | Ir within 0.5% | Ir at most +3% (8.5x node: this stage is not expected to move it) |
| vecpass | Ir within 0.5% | Ir at most +1% |
| closures, fib30, hashmap, loop5m, sieve, strings, structs | Ir within 0.5% | Ir within 0.5% |

The risk to the switch-off column is the ticket test in `Site::call`, which every closure call runs. If a call-heavy
kernel exceeds 0.5%, install the test only in the call closures of statements a step loop recorded. The risk to the
switch-on column is register pressure from variables kept for exits. Over budget on any cell: stop and report.

## 6. Out of scope

Callees with calls, return values or `defer` stay refused. Making `WJ_JIT_INLINE_STEP` the default is a separate
decision after this lands.
