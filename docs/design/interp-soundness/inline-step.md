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
   function (mutant `inlshadow`). It has no return value, type parameters, decorators or `self`; no argument is
   labelled. Facts only: no callee is chosen by its name.
2. Binding. A vector, map or struct handle binds the parameter to the caller's own slot: a parameter the callee
   mutates is the caller's place (`place::arg`), one it does not is a shared read, and for the latter a type the
   walker retags at binding (`vec_retag`) refuses. A struct local held as fields binds the same fields only for a
   mutated parameter (its place). A scalar local passed to a parameter the callee mutates is the walker's
   reference (`place::arg`, not coerced): a frame variable starts as the local's value and type, and after the
   callee's last statement the local receives the parameter's last value (copy-in, copy-out; mutant `inlnocopyout`
   drops the copy-out). Until then the local is unchanged, so an exit inside the callee still restarts the call from
   the original argument (mutant `inlparamalias` binds the local itself, and the restart runs the write twice). The
   callee sees no other path to the local: a module function reaches only its parameters. One local passed to two
   such parameters refuses (two references to one place; mutant `inlaliasok`), and so does a field or element place
   passed to one (the write-back is a store; mutant `inlfieldplace` binds a copy). Any other argument (a literal, a
   name, an expression) is a value: it is evaluated in the caller's frame before the callee's is pushed (mutant
   `inlargscope` evaluates expressions in the callee's frame) and binds a fresh variable coerced to the parameter type
   as the walker coerces it, which the callee may write as its own. A struct value refuses. Expressions machine code
   lowers only read, so evaluating an argument commits nothing, and a trap while evaluating one is an exit of the
   caller's statement. Mutant `inlparam` binds two parameters crosswise. Counters: `inlargexpr` (units whose inlined
   call binds an expression argument) and `inlmutparam` (a parameter the callee mutates), with firing gates
   `nofast-inlargexpr` and `nofast-inlmutparam`.
3. Body. Every statement must be machine code: any call (recursion included), `return` with a value and any
   statement the closures would run refuse, and `break`/`continue` reach only the callee's own loops. A refusal
   refuses the unit and `lower::lower` lowers it again without inlining, so the switch never loses a unit.
   A `return` without a value jumps to the call's join, the end of the body (`inl_return`; counter `inlreturn`,
   gate `nofast-inlreturn`), which is where the walker's call ends too (`call.rs::call_func`: `Ctl::Return`, then
   the frame's `defer`s, the unit value discarded by the call statement). It is exact because a return evaluates
   and commits nothing (it creates no exit and leaves `dirty` as it is), an inlined callee has no `defer` (no
   machine code for it, and the closures cannot run it inside a frame), the callee's lets and loop counters are
   machine variables dead after the call, and nothing of the call follows its body. Loops it leaves are left as a
   `break` leaves them (a pending `push` length is flushed only at helper calls and unit exits; a versioned loop's
   two copies each jump to their own lowering of the join). The join reconciles the variable types of its edges as
   an `if` join does: the caller's variables must arrive with one type, else the inline is refused (the only caller
   variables a callee can write are a mutated struct local's fields, retagged to their current type). A `return`
   with a value refuses: the walker evaluates the value, which can fail (`step_inline_return_value.wj`); mutant
   `inlretval` jumps without it. Mutants `inlret` (the return as the unit's exit: the call resumes at its
   statement after a store and fails loudly) and `inlretfall` (the return goes on with the next statement).
4. Exits. An exit inside the call resumes the closure engine at the call statement, which runs the whole call
   again. That is exact while nothing the program sees has changed: the call's lets and scalar parameters are its
   own, and the caller's variables are not written by it before its end (a place argument only by the copy-out).
   A flag (`dirty`, 0 at the call's start) is set after every statement that can commit a change (all but a `let`,
   an assignment to a name of the frame, and compound statements, whose own statements set it). An exit taken with the flag set leaves through a poisoned exit: the run
   fails loudly with an internal error naming the switch, never silently runs part of the call twice (mutant
   `inldirty`). Resuming inside the callee is stage 3.
5. Deferral. The primed loop is compiled at its first entry (mutant `deferinl` leaves it to the hotness counter).

## Pinned by
`tests/interpreter_jit_inline_step_test.rs` (`cargo test --release --test jit_inline_step`) over
`tests/engine_parity/step_inline_*.wj`: walker parity with the switch on and off, default and eager hotness; the
`stepinline` counter on exactly the inlinable programs (firing gate `nofast-stepinline`); the `inlargexpr` and
`inlmutparam` counters and their gates, and each argument refusal reason (`step_inline_args_refused.wj`); one unit for
the n-body program (`deferinl`); mutants `inlparam`, `inlshadow`, `inldirty`, `inlargscope`, `inlparamalias`,
`inlnocopyout`, `inlaliasok`, `inlfieldplace`; the `inlreturn` counter on exactly the programs with an inlined
`return` (`step_inline_early_return.wj`, `step_inline_return_loop.wj`, `step_inline_return_trap.wj`; firing gate
`nofast-inlreturn`) and mutants `inlret`, `inlretfall`, `inlretval`, each judged only after its program is shown to
reach the code it changes.

## Native call (step 2a)
A call statement the switch does not inline (the callee returns a value, calls, prints, or an argument does not bind
as the walker binds it) is a native call when the closure compiler registered its call site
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

## Pure helpers (S1)
A call of a module function in expression position (`s += get(v, i)`) is lowered into the loop's unit as its value
(`src/interpreter/resolved/jit/inline_pure.rs`, the `Expression::Call` arm of `expr_in` in `lower_expr.rs`; the same
switch). It is the rule `lower_struct.rs::inline_call` already applies to a pure struct method (p3.md), for a module
function. Counter: `inlinepure` (units with a pure inline); `nofast-inlinepure` leaves the call to the closures.
1. Which call. The callee is the site the closure compiler registered for this call expression (`Reg::call`; with the
   switch on, a small-integer result is registered too: the statement consumers of the registry require no return
   value). A local of that name in scope makes it a call of the local, which is never registered (mutant
   `pureshadow` looks the name up in the module instead). Facts only.
2. Shape. A declared return type; no type parameters, decorators, `self`, `async` or `extern`; every parameter a
   plain name; arity matches, no labels; no parameter the body mutates (`param_mutation`); a body of `let`s and a
   tail expression that machine code lowers; at most `MAX_INLINE` frames deep. A call inside the callee is not
   registered (its body is compiled outside the recording loop), so nested calls and recursion refuse. A struct
   result refuses. With `WJ_JIT_DEBUG` each refusal prints `[jit] call at FILE:LINE: not inlined (pure helper): WHY`.
3. Binding. A scalar argument is coerced to the parameter type as the walker coerces it; a struct local passed by
   value binds a copy of its fields; a map or struct handle binds the caller's slot (`coerce` passes them through).
   A vector handle binds the caller's slot only for a vector-typed parameter (a string, option, result or set/map type
   converts it), and every call checks that its first element needs no coercion (`rt::vec_bind_ok`): the walker
   rebuilds or retags a vector exactly when it does (`coerce.rs::needs_coerce`, `VecBody::retagged`). When it does,
   the unit leaves at the caller statement and the closure engine makes the call, which retags the caller's vector in
   place. The recording iteration already makes that call once, so the check trips only on a vector built after the
   unit compiled (`jit_inline_pure_coerce.wj` builds a fresh one each outer round: `vecretag` counts every round).
   A float read of an untyped literal gives the converted value, so today the check is defence in depth: mutant
   `pureguard` drops it and changes only the `WJ_JIT_DEBUG` counters (`jitexit`, `vecretag`).
4. Exits. Nothing in the callee stores, so at an exit inside it the program state is the caller statement's start:
   the exit resumes at the caller statement, whose real call reproduces any error with its location and backtrace
   (`jit_inline_pure_trap.wj`). The depth check the call stands for is the unit-entry stack check of `inline_call`.
5. The mutated-parameter refusal is defence in depth: a body of `let`s and a tail cannot store, so no lowered body
   mutates a parameter; mutant `puremut` only changes the `WJ_JIT_DEBUG` refusal reason.

Pinned by the `jit_inline_pure_*.wj` programs in `tests/interpreter_jit_inline_step_test.rs`: walker parity with the
switch on and off, default and eager hotness; the `inlinepure` counter on exactly the inlined programs (firing gate
`nofast-inlinepure`); mutants `pureshadow`, `pureguard`, `puremut`.

### Hoisted vector guard
Inside a loop that cannot change the guarded vector, the guard of rule 3 runs once per run of the loop
(`jit/hoist.rs::vec_guard`, `vbind_enter`; the same switch). Counter: `vbindhoist` (units with such a guard);
`nofast-vbindhoist` keeps every guard per call.
1. What the guard computes. `rt::vec_bind_ok` reads the caller's slot (`with_slot`, following a `Value::Ref`) and
   answers from (a) the value the slot holds, (b) the body's element tag, (c) whether the body is empty and (d) for an
   unpacked body, whether its first element is an untyped literal. It only reads (no `Rc::make_mut`, no view
   cleared), so it is in `SAFE_CALLS` by that list's own definition (hoist.md 1.4): a loop that calls it can still
   be versioned.
2. When. Pass A (hoist.md 1.1) records, for every loop L (a statement loop, and now the unit's own loop, whose
   preheader is the unit entry), the guarded slots (`LoopInfo::vbind`), whether any helper outside `SAFE_CALLS` is
   called inside L (`unsafe_`: closure-run statements, `call_unit`, `push`, the storing helpers) and the slots of the
   variables L defines (`defs`). The guard of `slot` is hoisted to L when `!unsafe_(L)` and `slot` is not in
   `defs(L)` (`LoopInfo::guards`); the outermost such loop owns it. Facts only: no callee or variable name is
   consulted. A loop body lowered twice in pass A (one callee inlined at two sites) keeps the union of both
   lowerings' facts.
3. Why the value cannot change within a run. (a) a new value in the slot is an assignment or a re-pointed reference:
   a closure-run statement (unsafe), or a native def (in `defs`). (b) a retag happens only in the walker's call
   binding (a closure-engine call: `run_stmt`, `call_unit`). (c) emptiness changes only through `push`, `pop`,
   `clear`, `insert`, `remove`, `truncate` or assignment: helpers outside the list or closure-run statements. (d) a
   native store writes payload bits only (a packed buffer keeps its tag and length; a struct row never needs
   coercion); an element store into an unpacked body is `index_set` (unsafe).
4. Form. At L's preheader a machine-code flag (a Cranelift variable, never a program value) is cleared; each guard
   becomes "if the flag is clear: call `vec_bind_ok` (fallible, unchanged) and set it". The first guard of each run
   is today's guard at today's place, so a failing check leaves at the same caller statement with the same state;
   the later ones would compute the same answer (3). A loop that runs zero times checks nothing; every unit entry
   and every new run of L checks again (`jit_inline_pure_hoist.wj` builds a fresh literal vector each outer round:
   `vecretag` counts every round). The element read keeps its own bound check per call
   (`jit_inline_pure_hoist_trap.wj`).
5. Refused (the guard stays per call, `vbindhoist` 0): L replaces the vector (a closure-run assignment) or pushes to
   it (`jit_inline_pure_hoist_refused.wj`), or calls any helper outside `SAFE_CALLS`; the slot is defined in L
   (defence in depth: a vector handle is never a native def). Mutant `vbindany` hoists regardless of the facts: in
   the refused program's last loop an empty vector (no conversion needed) gets an untyped literal pushed mid-run, and
   the guard after the push no longer leaves for the walker's retag. A float read of an untyped literal gives the
   converted value, so like `pureguard` it changes the `WJ_JIT_DEBUG` counters (`jitexit`, `vecretag`) only.

Pinned by `jit_inline_pure_hoist{,_trap,_refused}.wj` (walker parity as above) and
`the_vbindhoist_counter_fires_exactly_where_the_loop_keeps_the_vector`, `the_vbindhoist_gate_and_mutant_fire`.
