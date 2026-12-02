---
status: current
last_verified: fb043d743a24
---
# Soundness: inlining a step-loop call into the loop's unit (`WJ_JIT_INLINE_STEP`, stage 1)

Design: stage 1 of the step-loop unit plan (interp-step-loop-unit.md on branch `perf-interp-l23-design`, not yet merged). Code: `src/interpreter/resolved/jit/inline_step.rs`, with
`note_step_call` and `OsrSite::prime` in `src/interpreter/resolved/osr.rs`, the exit and registry hooks in
`src/interpreter/resolved/jit/lower.rs` (`new_exit`, `exit_body`, `reg`, `native`) and the poisoned exit in
`execute` (`src/interpreter/resolved/jit/osr.rs`). It is a DEBUG switch, off by default (`WJ_JIT_INLINE_STEP=1` or
the hidden `wj run --jit-inline-step`); off, no call is recorded and no loop is primed. A loop's live-ins come from
the ordinary analysis (`collect` in `jit/osr.rs`), which reads a call's arguments like any other operand, switch on or
off (mutant `noargnames` leaves them out: the n-body call is then not inlined).

## What it does
A loop whose body calls a plain module function (`while step < n { advance(bodies, dt); step += 1 }`) spends its time
in the call: each call enters and leaves the callee's own loop units. With the switch on, the call statement is lowered
into the loop's unit: the callee's body in a frame of its own (it sees only its parameters and its lets), against the
callee's statement registry. The loop is compiled on its first entry (the deferral rule), so the callee never becomes a
unit of its own first. Counter: `stepinline` (units that inline a step call).

## Why it is observationally the closure engine
1. Which call. The callee is the one `expr.rs::call` resolves: no local of that name is in scope, then the module's
   function (mutant `inlshadow`). It has no return value, type parameters, decorators or `self`; arguments are names
   or literals. Facts only: no callee is chosen by its name.
2. Binding. A vector, map or struct handle binds the parameter to the caller's own slot: a parameter the callee
   mutates is the caller's place (`place::arg`), one it does not is a shared read, and for the latter a type the
   walker retags at binding (`vec_retag`) refuses. A struct local held as fields binds the same fields only for a
   mutated parameter (its place). A scalar binds a fresh variable coerced to the parameter type as the walker
   coerces it; a mutated scalar parameter refuses. Mutant `inlparam` binds two parameters crosswise.
3. Body. Every statement must be machine code: `return` (mutant `inlret`), any call (recursion included) and any
   statement the closures would run refuse, and `break`/`continue` reach only the callee's own loops. A refusal
   refuses the unit and `lower::lower` lowers it again without inlining, so the switch never loses a unit.
4. Exits. An exit inside the call resumes the closure engine at the call statement, which runs the whole call
   again. That is exact while nothing the program sees has changed: the call's lets and scalar parameters are its
   own, and the caller's variables are not written by it. A flag (`dirty`, 0 at the call's start) is set after every
   statement that can commit a change (all but a `let`, an assignment to a name of the frame, and compound
   statements, whose own statements set it). An exit taken with the flag set leaves through a poisoned exit: the run
   fails loudly with an internal error naming the switch, never silently runs part of the call twice (mutant
   `inldirty`). Resuming inside the callee is stage 3.
5. Deferral. The primed loop is compiled at its first entry (mutant `deferinl` leaves it to the hotness counter).

## Pinned by
`tests/interpreter_jit_inline_step_test.rs` (`cargo test --release --test jit_inline_step`) over
`tests/engine_parity/step_inline_*.wj`: walker parity with the switch on and off, default and eager hotness; the
`stepinline` counter on exactly the inlinable programs (firing gate `nofast-stepinline`); one unit for the n-body
program (`deferinl`); mutants `inlparam`, `inlshadow`, `inlret`, `inldirty`.

## Native call (step 2a)
A call statement the switch does not inline (the callee returns early, calls, prints, binds a mutated scalar, or an
argument is not a name or a literal) is a native call when the closure compiler registered its call site
(`Reg::call`: a module function, never a local closure of that name) and the callee can be a function unit
(`compile::fn_unit_ok`: no return value, a loop in its body, not `main`). The unit calls `rt::call_unit`, which keeps
`rt::run_stmt`'s protocol and runs the closure compiler's own call site (`expr.rs::Site::call`), so the callee, its
arguments (evaluated left to right by their own codes), its frame and its function unit are the closure engine's.
It counts as machine code for the refusal rule. Counter: `callunit` (calls completed); `nofast-callunit` leaves the
statement a closure-run one.
1. Before the call, the caller's variables in scope go to their slots (mutant `callnospill`); after it they come
   back, with the type check that leaves after the statement on a change (`callnoreload`).
2. The caller's views and resolved cells end at the call (`callkeepviews`); the call is a helper that is not
   read-only, so a loop around it is not hoisted.
3. An error the call raises leaves after the statement with the error (`callswallow`); the statement and the call
   are marked as the closure engine marks them, so locations, backtraces and failing-frame locals match
   (`callnomark`).
4. Machine code never runs under `--hot`; a debug assertion pins it in `call_unit`.
Pinned by the `jit_callunit_*.wj` programs in the same test file: walker parity, the `callunit` counter on exactly the
native calls, and the five mutants.
