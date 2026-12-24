---
status: proposal
last_verified: ff8302447cd9
---
# Soundness: leaving an inlined step call after it changed state (`WJ_JIT_INLINE_STEP`)

> **Proposal: not implemented.** Option B (the resume ticket) is approved and not built yet. Stage 1 is built as
> shadow stores (section 8); stages 2 to 5 are not.

Companion to `inline-step.md` (section 4: exits, `dirty`, the poisoned exit). Code today:
`src/interpreter/resolved/jit/inline_step.rs` (`Inl::dirty`, `note_commit`, `poison_if`),
`src/interpreter/resolved/jit/lower.rs` (`new_exit`, `exit_body`, `in_scope`), `execute` in
`src/interpreter/resolved/jit/osr.rs` (the poison exit), and the call path `Site::call` / `fill_frame`
(`src/interpreter/resolved/expr.rs`) with `enter_compiled` / `bind_params` / `leave_compiled` (`mod.rs`).

The rule this note serves: **a program the walker runs never stops because of the switch, and an iteration whose
effects already happened is never run again.** Today an exit inside an inlined call after the callee committed a store
is turned into the loud error `internal: WJ_JIT_INLINE_STEP: machine code left an inlined call after it changed state`
(exit status 1, reported at the call statement). That was the honest stage-1 answer; this note replaces it with a
correct one.

Option B (the resume ticket) is approved. Section 4 answers the integrator's five conditions with file:line
references at 3383f7a8d; section 7 is the prototype plan.

## 1. Diagnosis

Measured at 3383f7a8d with a release build, each program run by the walker and by the resolved engine with
`WJ_JIT_INLINE_STEP=1`, at default hotness and at eager hotness (`WJ_JIT_LOOP_HOT=0`). All 7 programs inline exactly
one step call (`stepinline 1`) and stop with the poison error at that call, at both hotness levels (14 diffs). The
diffs are the same at 01b3684ff, so nothing recent introduced them. With the switch off, the same callee bodies run as
function units and take ordinary, silent exits at the sites below (`WJ_JIT_DEBUG` "failed check" lines).

| program | walker | exit site inside the callee | effect already committed | cause |
|---|---|---|---|---|
| step_inline_trap_after | panic, rc 101: divide by zero at 9:13 | `v[0] = v[1] / k`, k = 0 | `v[i] += 1` loop | trap after store |
| jit_fnunit_trap_glue | panic, rc 101: divide by zero at 10:13 | `let z = 1000000 / (299 - c)` at c = 299 | first loop's `xs` stores | trap after store |
| jit_fnunit_trap_loop2 | panic, rc 101: divide by zero at 14:30 | `7 / (350 - c)` in the second loop | first loop, `xs[0] = z % 1000` | trap after store |
| jit_fnunit_trap_oob | panic, rc 101: index 5 out of bounds at 14:32 | `xs[(c / 340) * 5]` in the second loop | first loop's stores | trap after store |
| jit_loop_defer_trap | panic, rc 101: index 3 out of bounds at 12:20 | second loop bound `xs.len() + (c / 399) * 3` | first loop and earlier second-loop iterations | trap after store |
| jit_fnunit_alias | runs, rc 0, 6 lines | `grow`: `a[i] = (a[i] + b[0]) % 1000` after `b.push(..)` | the push | helper deopt after store |
| jit_hoist_scalar_store | runs, rc 0 | `run`: `bytes[j] = (cs[j].n % 200) as u8` (`index_set` on `Vec<u8>`) | `cs[i].a +=`, `w[j] =` in the same iteration | helper deopt after store |

Two causes, one mechanism:

- **Trap after store (5 programs).** The walker panics with a message, location, backtrace and the failing frame's
  locals. The machine code's checked operation (`bail_if`: overflow, division, bounds) exits, which is right, but the
  exit is poisoned because the callee already stored. Stdout matches the walker up to the error; stderr and exit status
  do not.
- **Helper deopt after store (2 programs).** A fallible helper (`index_get`, `index_set`, `push`, ...) returns its
  failure value for a *representation* reason the closure engine handles fine, not for a program error. Narrowed with
  single-parameter variants: aliasing is not the cause of `jit_fnunit_alias`; any callee that pushes and then reads
  the pushed element through a checked helper fails the same way (the switch-off function unit takes 20 silent exits on
  the same statement). The other sections of `jit_fnunit_alias` (rows, pk, pushrows, floats, bytes) pass on their own.
  These two programs are the serious ones: the walker finishes normally, and the switch stops the program.

The common mechanism: every exit resumes at the *call statement* (`new_exit` cuts the path to `path_len`), so after a
commit the only choices today are "run the call again" (wrong: effects twice) or "stop" (the poison). The fix is a
third choice: resume *inside* the callee.

### What counts as an exit and what counts as an effect

These facts hold for any option below.

- **Exit points** inside a callee: every `bail_if` (integer overflow, division by zero, `i64::MIN / -1`, negation,
  signed and unsigned casts, f32 range checks, the row-view guard in `lower_rows.rs`, hoisted row bounds in
  `hoist.rs`), and every fallible helper call (`call(.., fallible = true)`): `index_get`, `index_set`,
  `index_field_get/set`, `index_nested_get/set`, `field_get/set`, `push`, `len`, `int_op`, `map_get`, `map_insert`,
  `vec_bind_ok`. Helpers fail before they commit, and every exit resumes at the start of a statement (`stmt_exit`), so
  no statement is ever half done when control leaves. The JIT as a whole already relies on this.
- **Effects:** exactly what `note_commit` marks: any statement except a `let`, an assignment to a frame name,
  compound statements, and `break`/`continue`. In practice, stores into a caller-visible vec, row or struct, and pushes.
- Inside a frame, `run_stmt` is refused, so there are no closure-run statements and no "after" exits inside an inlined
  callee. Every exit is a "before" exit at a statement start.

## 2. Option A: inline only callees that cannot exit after an effect

Decide at inline time, from IR facts, whether any exit point is reachable after an effect on some path through the
callee, and refuse the inline if so.

- **Analysis.** Walk the callee body in statement order, tracking `may_have_committed`. It becomes true after the
  first effect statement, and loops are handled conservatively: a loop body that contains an effect makes *every* exit
  in the loop post-effect (the second iteration follows the first iteration's store), and so does every statement after
  the loop. An exit point is any statement whose lowering may emit a `bail_if` or a fallible helper call. That set
  must be computed from the lowering itself (a dry run of `stmt_in` that records the emitted exits), not from a
  separate syntactic list, or the two will drift.
- **Refusal reason**, printed under `WJ_JIT_DEBUG`: `step call not inlined: <callee> can exit after a store (line N)`,
  counted in a new `inlrefusedexit` counter, with a firing gate (one engine_parity program must refuse, and the counter
  must be non-zero there).
- **Coverage.** This is where Option A fails. The probe callees store and then read through checked accesses, in loops:

| probe | today, switch on | under A | why |
|---|---|---|---|
| nbody | 1,920 Ir/step | refused, back to callunit at about 7.4k | the j loop stores `bodies[i].v*`/`bodies[j].v*`, and the next iteration reads `bodies[j].x` through a bounds- and type-checked row access; the k loop stores, then reads |
| nbodyf32 | 890 | refused, about 7.4k | same shape |
| ret, mutscalar, nonname | about 1.9k | refused, about 7.4k | same `advance` shape |
| vecpass | 38 per call | 38 per call | pure `get`, no store: kept |
| retval, nested | about 14.1k / 14.6k | unchanged | not inlined today |

  Option A refuses every probe the switch exists for, a 3.9x regression on the main kernel. Recovering them needs a
  range and type proof that the post-store accesses cannot fail (A+): `j < bodies.len()` across a loop that does not
  change the length, element kind stable under the stores, no overflow on f64 paths. That is possible for nbody, but
  it is a second prover beside the hoist versioning, fragile under small source changes, and it still leaves the
  deopt-after-store class (`jit_fnunit_alias`) needing refusal. A is a fine *fallback* inside B (section 5), not the
  answer.

## 3. Option B: resume precisely inside the callee

When an exit fires after a commit, rebuild the callee's frame and resume the closure engine at the exiting statement,
inside the callee. Nothing is run twice, and traps report from the right frame.

### What changed since the step-3 NO-GO

The step-3 note (af6eeb2dc) judged this 600 to 900 lines with a high-risk "materialize the callee" piece, for a stage
that moved no kernel. Three things are different now:

1. **It is a correctness blocker, not a speed stage.** The switch cannot become the default while 7 parity programs
   stop, and the probes that need inlining (nbody 1,920 vs 7.4k) need it on.
2. **The machinery exists.** Function units already resume at any statement inside a real pushed frame
   (`osr::enter_body` then `resume`/`level`/`statements`/`iterations`, with `for_` counters read from the spill buffer).
   Every inlinable callee has a `unit_reg`, which implies `record_all`, which implies `fn_unit_ok`, so every inlinable
   callee already has the compile.rs body hook (prologue, then `enter_body`), and every callee statement is already
   required to be resumable (the check in `inline_step.rs` plus `check_block`).
3. **The call path is shared and return-as-jump has landed**, so the callee's exits, returns and frame slots are
   already described by `Inl::frames` and the callee registry.

So the "materializer" no longer has to build a frame by hand. It can let the real call build it.

### Design: the resume ticket

File:line references are at 3383f7a8d. "Unverified" marks a claim the code reading did not settle; each one has a
gate or a stage that settles it.

1. **Exit.** Every exit inside an inlined call records a ticket (not only a post-commit one: `dirty`, `note_commit`
   and `poison_if` go, `inline_step.rs:183-185, 304-337`, `lower.rs:642-646, 718-720`, `jit/osr.rs:374-385`). At
   lowering, `new_exit` (`lower.rs:633-647`) keeps what it cuts today: the callee part of the path
   (`path[path_len..]`) and the callee's bindings (`in_scope` stops at `frames.first()`, `lower.rs:612`; the ticket
   walks the scopes from there on). At run time `execute` writes the caller's spills exactly as now
   (`jit/osr.rs:386-391`), then builds the ticket from the spill buffer and the caller's slots, then returns; the caller
   resumes at the call statement (`resume`, `jit/osr.rs:102, 124, 202`).
2. **Re-entry.** The first code the caller's resume runs is the call statement (`level` runs the innermost level from
   its `idx`, `jit/osr.rs:612-644`; `statements`, `646-651`), whose closure is `site.call` (`expr.rs:506`).
   `Site::call` (`expr.rs:617-626`) checks the ticket before `fill_frame`: on a match it takes it, pushes the ticket's
   parameter values as the frame's parameter slots, resizes to `nslots`, and calls `run_compiled_at(.., bound =
   true)`, which skips `bind_params` (`mod.rs:121`). No argument code runs.
3. **Resume.** `run_compiled_at` runs `enter_compiled` (`mod.rs:213-232`) and the body closure: the prologue boxes the
   mutated parameters (`compile.rs:291-306, 323-325`), then, before `site.armed` (`compile.rs:326`), the hook takes
   the resume half of the ticket (keyed by its frame base), writes the callee's locals into their slots, and calls
   `resume(it, b, callee_reg, callee_path, ticket_buf, None)`. `finish_value` and `leave_compiled` follow as for any
   call; the hook returns `Unit` as the function-unit path does (`compile.rs:327-328`).

Trap mid-statement and deopt mid-statement work as before: an exit leaves at the start of its statement with nothing
of it committed, and the closure engine runs that statement inside the real callee frame, raising the walker's error
(message, location, backtrace, failing-frame locals) or finishing with its general helpers.

## 4. The integrator's conditions

### Condition 1: parameters come from the ticket; no argument is evaluated, nothing is re-bound

Parameter kinds the inliner binds today (`Arg`, `inline_step.rs:71-81`, chosen at `99-131`):

| kind | when | how stage 1 binds it | callee may write it? | ticket entry (built in `execute`) |
|---|---|---|---|---|
| by-value scalar | non-mutated name (`105`), literal (`125`), expression (`127`) | fresh machine variable, coerced to the parameter type, slot `NO_SLOT` (`163-168`) | yes, if the parameter is mutated and the argument is a literal or expression | `value(buf[p], ty_at_exit)` (`kinds.rs:266-271`): the callee's **current** value, which equals the post-coercion value when the callee has not written it |
| scalar place | mutated parameter, scalar local (`106`) | copy-in/copy-out today (`172-179`, `244-253`); aliased under this design (condition 2) | yes | a `Value::Ref` to the caller's cell, built after the caller's spills are written |
| handle, mutated | `Vec`/`Map`/struct handle (`103`, `m` true) | the caller's own slot (`157`) | yes, through stores | a `Value::Ref` to the caller's cell (as `place::arg` makes it) |
| handle, read-only | same, `m` false and no retag (`103`) | the caller's own slot | no (`param_mutation`) | the caller slot's value (an `Rc` clone: no element is copied) |
| struct local, mutated | caller struct held as fields (`104`) | the caller's field variables (`158`) | yes, field by field | a `Value::Ref` to the caller's cell |
| refused | field/index place of a mutated parameter (`120-122`), struct value (`123`), a name of another class (`108-116`), `&mut` argument (`expr.rs:451`) | not inlined | | |

What happens to an aggregate the callee changed before the exit: **no inlined parameter holds a by-value aggregate.**
A parameter the callee mutates is a place in the walker and in the closure engine (`expr.rs:457`, `place::arg`;
boxed by the prologue, `compile.rs:214-218, 291-300`), and the inliner binds it to the caller's own slot or fields; a
struct value refuses (`inline_step.rs:123`); an expression argument binds only a scalar (`coerce_param` lowers through
`expr`, `lower_struct.rs:231-234`). So the callee's changes before the exit are already in the caller's object, the
ticket hands over a reference to that same object, and nothing is copied or moved: runtime values are `Rc`-shared,
there is no move at run time, so "double move" cannot arise. An "owned `Vec`" parameter is the read-only-handle row
(not mutated) or the mutated-handle row (a place).

What `bind_params` does today (`mod.rs:295-318`): skips `self`; keeps an integer already of the declared width;
deopts the call to the walker (`Ok(false)`) when an unboxed parameter holds a `Value::Ref` (`307-309`); otherwise
replaces the slot with `coerce(v, p.type_)` (`310-311`) and deopts when a typed parameter is not a small integer
(`312-314`). Under the ticket it does not run (`bound = true`), so the deopt and the second coercion cannot happen.
The handle rows rely on stage 1's existing assumption that binding a handle is the identity (`inline_step.rs:103`
refuses the retag types); unverified: that the ticket's read of a read-only handle (`read` on the caller slot, as
`load_struct` uses it, `jit/osr.rs:414, 444`) gives the value `expr_arg` would have pushed for a boxed caller local.
Settled by the matrix row "read-only handle, boxed caller local" (stdout parity).

Consequence: the effectful-argument refusal and the `inlrefusedexit` counter of the base note are dropped. They were
moot anyway: machine code lowers only reading expressions, so an argument cannot have effects.

### Condition 2: a mutated scalar parameter is written to the caller exactly once

The base note was wrong here: at 3383f7a8d the caller's variable receives the parameter only at the join
(`inline_step.rs:244-253`); at an exit the live value is the frame variable `p` (`175-178`), slot `NO_SLOT`, outside
`in_scope`, so the exit writes the caller's **old** value and the callee's change would be lost.

Design: **bind the caller's variable itself** (what mutant `inlparamalias` does today, `inline_step.rs:171`) and
delete copy-in/copy-out. The walker writes through the reference at once, so aliasing is the walker's semantics.
Then:

| path | where the caller's variable is written | count |
|---|---|---|
| callee runs to its end or `return`s | by the callee's own assignments to the variable; no copy-out exists | each assignment once |
| exit inside the callee | the caller's ordinary spill: the variable is in `in_scope` (`lower.rs:609-631`), stored by `exit_body` (`lower.rs:721-726`), written to its slot by `execute` (`jit/osr.rs:386-388`) | once |
| after resume | the resumed callee writes through the `Value::Ref` in the ticket (built after that spill, so it names the cell the spill wrote; a `fresh` boxed spill makes a new cell, `jit/osr.rs:453-455`) | each later assignment once |

The one-local-to-two-parameters refusal stays (`inline_step.rs:133-137`). Unverified: whether aliasing changes the
hoisting facts of the caller loop (the callee's writes now `note_def` the caller's slot, `lower.rs:565-569`); the
mutscalar probe measures it. Fallback if it does: keep copy-in/copy-out and add the substitution "the exit stores `p`
into the caller variable's spill entry, with `p`'s type at the exit"; the table is then the same with that one store.

Gate, `step_inline_place_resume.wj` (new, in tests/engine_parity):

```
fn step(xs: Vec<int>, acc: int, k: int) {
    acc = acc + 7                        // mutated scalar parameter, changed
    xs.push(acc)                         // committed store
    xs[0] = xs[0] + xs[xs.len() - 1]     // push-then-read: helper deopt exit (the `grow` shape)
    acc = acc * 2 + k                    // callee reads it after resume, writes again
    xs[1] = xs[1] + acc
}
fn main() {                              // loop in a function the inliner compiles; caller reads acc after each call
    let mut xs: Vec<int> = [0, 0]
    let mut acc: int = 1
    let mut i = 0
    while i < 40 { step(xs, acc, i); acc = acc % 1000; i += 1 }
    println("${acc} ${xs[0]} ${xs[1]} ${xs.len()}")
}
```

Mutants, judged with `killed` (`tests/common/mutant.rs:68-81`), reach `inlresume > 0` in the baseline, kill
predicate "stdout differs, exit status equal, no `internal:` in stderr":
- `inlplacenone`: the exit leaves out the spill of caller variables bound to a place parameter (zero writes): the
  resumed callee starts from the value before `+ 7`.
- `inlplacetwice`: after the resumed call returns, the exit-time value is written to the caller variable again: the
  `acc * 2 + k` write is lost.

### Condition 3: ticket identity and the prologue

The ticket holds the callee (`Rc<FuncDef>` pointer), the call site (the call expression's address, the key of
`Reg::call`), the caller frame base `b`, the parameter values, the callee part of the path, the callee spills and a
copy of the spill buffer (callee `for` counters live there: hidden variables bound in scope, `lower.rs:1245-1248`).
`Site::call` consumes it only on an exact match of all three keys, with `Option::take`, so at most once; condition 4
makes it at least once.

| case | what happens |
|---|---|
| recursion of the callee | impossible inside the inlined body: any call refuses the inline (`inline_step.rs:24-26`; `native_call` is off inside a call, `lower.rs:1010-1013`); after resume the callee runs from the same body, which has no call |
| caller recursion (the loop's function is recursive) | the key includes `b`; nothing runs between the exit and the call statement in frame `b` (`level`, `jit/osr.rs:612-644`), so a deeper frame cannot see the ticket |
| a second call of the same callee later in the same statement | impossible: a step call is the whole statement (`inline_step.rs:91`), the callee returns nothing (`compile.rs:203`), so it cannot appear inside an argument; argument code does not run under the ticket anyway |
| the callee calling itself after resume | impossible (first row); if a future change allowed it, the inner call's base differs from the ticket's, and the ticket was already taken |

Prologue effects, each once on the resumed path and never in the machine-code part, as in an uninlined call:

| effect | where | once? |
|---|---|---|
| `mark` of the call site | `expr.rs:618` | yes (the uninlined call marks once too) |
| depth / stack check | `enter_compiled` `mod.rs:214`, `call.rs:698-710` | yes, but see the finding below |
| backtrace frame, walker scope, `depth += 1` | `mod.rs:218-230`, undone by `leave_compiled` `236-250` | yes |
| parameter coercion | `bind_params`, skipped (`bound = true`) | zero times on resume; the ticket's values are the post-coercion ones |
| boxing of mutated parameters | prologue, `compile.rs:291-306, 323-325` | yes, on the ticket's values, as on fill_frame's |
| hotness tick / function-unit entry | `compile.rs:326-333` | skipped on resume (the ticket's hook runs first); counters only, no output |
| JIT call counter `calls` | `try_jit`, only for `Body::I` (`mod.rs:114-119`) | not reached: a step callee has no return value, so `Body::V` |
| panic poisoning of lock guards | `poisoning(.., top)`, `compile.rs:318` | yes: resume runs inside the body closure |
| defers | none: `defer` is never compiled (`stmt_island`, `compile.rs:715-718`; `stmt_list` propagates the refusal, `compile.rs:474, 565, 583`), so a callee with a `defer` has no `CompiledFn`, no `unit_reg`, and is not inlined (`inline_step.rs:92-95`) | the callee cannot have registered a defer |

**Finding (changes the plan):** `execute`'s stack check runs only for `plan.inlines || plan.pureinl`
(`jit/osr.rs:342`), not for `stepinl`. Today an inlined step call therefore skips the depth check the uninlined call
makes before any effect; with the ticket the check would run at re-entry, after the callee's effects. Fix in stage 1:
add `stepinl` to that condition, so a unit whose inlined call might not fit leaves to the closures before it runs,
and re-entry (one frame, at least 64 frames or 1 MiB of margin, `call.rs:688-696`) cannot fail. Gate: unverified
whether a test can lower `max_depth`; if it can, a recursive caller near the limit, parity with the walker.

Defer gate, `step_inline_defer_resume.wj` (new, in tests/engine_parity):

```
fn grow(xs: Vec<int>, k: int) {          // inlined; exits after a store (push-then-read)
    xs.push(k)
    xs[0] = xs[0] + xs[xs.len() - 1]
}
fn grow_logged(xs: Vec<int>, k: int) {   // same body with a defer: not compiled, never inlined
    defer println("done ${k}")
    xs.push(k)
    xs[0] = xs[0] + xs[xs.len() - 1]
}
fn run(xs: Vec<int>) {
    let mut s = 0
    while s < 30 { grow(xs, s); if s % 10 == 0 { grow_logged(xs, s) } s += 1 }
}
fn main() {
    defer println("main done")
    let mut xs: Vec<int> = [0]
    run(xs)
    println("${xs[0]} ${xs.len()}")
}
```

Asserts: walker parity on stdout, stderr and status at both hotness levels (each `done` line once, in order; `main
done` once, last); `inlresume > 0`; under `WJ_JIT_DEBUG` `grow_logged` is reported not inlined ("no statement
registry"), so a change that lets `defer` compile fails this test and must extend the ticket.

### Condition 4: an unconsumed ticket is a hard error in release builds

Checked with an ordinary `Err` (an `internal:` semantic error naming the switch), never only `debug_assert!`:

1. `Site::call`: a ticket is present and does not match this call.
2. Right after `resume` returns, `Ok` or `Err`, in `enter` (`jit/osr.rs:102`), `enter_body` (`124`) and
   `enter_for` (`202`): the call statement is the first thing the resume runs, so a ticket still present means it was
   skipped. An `Err` from the resume is replaced by the internal error (the original is kept in its text).
3. At the top of `execute` (`jit/osr.rs:326`): a ticket from an earlier exit still present.

Program end needs no check: every exit passes point 2 before control returns to the program. Mutant `inlticketkeep`
(the match in `Site::call` never takes the ticket) must produce the internal error on step_inline_trap_after; this is
the one mutant whose expected outcome is the error.

### Condition 5: every live callee local is restored with its declared kind

Callee bindings at an exit, all machine variables or struct locals (an opaque `let` would be a closure-run statement,
refused inside a frame, `lower.rs:654-656`):

| binding | slot in the frame | restored as |
|---|---|---|
| scalar `let` (int of any width, `f64`, `f32`, `bool`) | its slot + `SLOTS` in the unit (`lower.rs:557-563`), minus `SLOTS` | `write(it, base + slot, callee_reg.kind(slot), value(bits, ty), fresh)` (`jit/osr.rs:453-463`, `kinds.rs:266-271`); `f32` is held as `f64` bits (`stored32`, `lower.rs:1049`) and comes back as `Value::Float(_, F32)` |
| struct `let` | its `let` slot (`lower_struct.rs:97`) | `make_struct` (`jit/osr.rs:429-432`) |
| `for` counter and end | none (hidden) | read by `level` from the ticket's buffer copy (`jit/osr.rs:629-632`) |
| parameters | the callee's parameter slots | the ticket's parameter entries (condition 1) |

The kind comes from the callee's registry (`kind` on `unit_reg`), and the type from the variable's `Ty` at the exit
(`Spill::ty`, recorded per exit as for the caller's spills).

Matrix test, `step_inline_resume_matrix.wj` (new, in tests/engine_parity) (one callee per row, each called from a step loop,
each printing its results after the loop; stdout, stderr and status parity at both hotness levels, `inlresume > 0`
on every row through a per-row program split if needed):

| live at the exit \ exit kind | helper deopt (push-then-read) | trap (div by zero; error output with locals) | bounds trap in a nested `for` | exit in a `for` body (counter from buffer) |
|---|---|---|---|---|
| `i64` let | x | x | x | x |
| `i32`, `u8` lets | x | x | | x |
| `f64` let | x | x | | x |
| `f32` let | x | x | | x |
| `bool` let | x | | | x |
| struct `let` (copy struct of floats) | x | x | | x |
| by-value scalar parameter, written before the exit | x | x | | x |
| scalar place parameter | x | x | | |
| read-only handle, boxed caller local | x | | | |
| mutated handle and mutated struct local | x | x | | |

Trap columns also check the failing frame's locals in stderr, which print the restored values.

Mutants, each killed by **wrong output** (`killed`, kill predicate: stdout differs, exit status equal, stderr has no
`internal:`), reach `inlresume > 0` in the baseline run:

| mutant | change | program that kills it | why the output is wrong and not a crash |
|---|---|---|---|
| `inlrestart` | resume at the call statement and run the whole call again (stage 1 without the poison) | `step_inline_resume_grow.wj`: `grow` pushes then reads, 50 calls, prints `xs.len()` and `xs[0]` | the push happens twice per exit: a longer vector, a larger sum; the rerun completes normally |
| `inlnospill` | `exit_body` omits the stores of the callee's variables; the ticket still restores from the buffer | `step_inline_resume_matrix.wj`, `i64` and `f64` rows (`let s = xs[0] * 3 + 1` before the exit, `xs[1] = s` after it) | the buffer slot holds 0 (`buf.resize(n, 0)`, `jit/osr.rs:335`), which restores as a well-typed `0` / `0.0`: a wrong number, no type error |
| `inlreeval` | `Site::call` ignores the ticket's by-value parameters and runs the argument codes | `step_inline_resume_reeval.wj`: `bump(xs, xs[0] * 2)`, callee stores `xs[0] = 5`, exits (push-then-read), then `xs[1] = xs[1] + k` | the re-evaluated `k` is 10, not the original `xs[0] * 2`: a wrong sum |

`inldirty` and `inlnocopyout` are retired (their code goes); `inlparamalias` becomes the design and is retired. The
other stage-1 mutants stay.

## 5. Option C: make the exits happen before the effects

Hoist every guard of the callee to call entry (versioning), or buffer the callee's stores until it finishes. Neither
is general: nbody reads back what it stores, so its guards depend on its own stores and cannot all move to entry, and
store buffering means every read must check the buffer. In effect C collapses into A+ (prove the late exits away),
with the same limits. Not recommended.

## 6. Recommendation: Option B, no refusal

Implement the resume ticket as specified in sections 3 and 4. No inline is refused for exit reasons: the ticket
carries every parameter, so the effectful-argument refusal of the base note is dropped. Option A's analysis is not
built.

### Ir per step (callgrind, whole-run marginal)

| probe | off | on today | bar (+3%) | on, Option B (estimate) |
|---|---|---|---|---|
| nbody | about 7.4k | 1,920 | 1,977 | 1,920 to 1,977 |
| nbodyf32 | callunit, re-measure | 890 | 916 | 890 to 916 |
| ret | 7,386 | 1,915 | 1,972 | 1,915 to 1,972 |
| mutscalar | about 7.4k | 1,921 | 1,978 | aliasing may lower it (no copy-out) |
| vecpass | 2,186 per call | 38 per call | | 38 |
| retval, nested | about 14.1k / 14.6k | not inlined | | unchanged |

The only hot-path cost is register pressure: callee variables stay live to the exit blocks. The exit blocks
themselves are cold, and `dirty` and the poison branches leave the hot path.

### Gates (automated, no exception list)

1. **Parity.** Every engine_parity program, with the switch on and off, at default and eager hotness, equals the
   walker on stdout, stderr and exit status. `corpus_parity` gains the switch-on axis, with no skip list. The 7
   programs of section 1 are the proof.
2. **The loud-failure test flips.** `a_call_that_fails_after_changing_state_fails_loudly_with_the_switch_on`
   becomes a parity test with `inlresume > 0`.
3. **Firing gates.** Counter `inlresume` (exits resumed inside a callee): non-zero on step_inline_trap_after, the
   `grow` program, step_inline_place_resume, step_inline_defer_resume and every matrix row; zero on nbody (no exit
   taken). Firing gate `nofast-inlresume` (resume at the call statement as today, with the poison) must flip the
   7 programs back to the internal error.
4. **Mutants** (section 4): `inlrestart`, `inlnospill`, `inlreeval`, `inlplacenone`, `inlplacetwice`, each killed
   by wrong output with reach `inlresume > 0`; `inlticketkeep`, killed by the internal error. Kept: `inlparam`,
   `inlshadow`, `inlret`, `inlretfall`, `inlretval`, `inlargscope`, `inlaliasok`, `inlfieldplace`, `deferinl`.
   Retired with their code: `inldirty`, `inlnocopyout`, `inlparamalias`.
5. **Probes.** The bar column above, and `stepinline` stays 1 on each probe.

### What must be re-verified

- `inline-step.md` section 2 (scalar places: aliased, no copy-in/copy-out) and section 4 (exits: the ticket) are
  rewritten; its "Pinned by" list gains the new tests and mutants and loses the retired ones.
- The unverified items: the read-only handle read for a boxed caller local (condition 1, matrix row); the effect of
  aliasing on hoisting facts (condition 2, mutscalar probe); whether a test can lower `max_depth` (condition 3).

## 7. Prototype plan

nbody first: it is the kernel the switch exists for, and it takes no exit, so it measures exactly the cost of keeping
callee variables recoverable.

| stage | content | exit criterion |
|---|---|---|
| 0 | Re-measure the four probes at the branch base (release build, callgrind, whole-run marginal) | within 1% of 1,920 / 890 / 1,915 / 1,921, else record the new base and report it before going on |
| 1 | `Exit` gains the callee part (path, spills over the callee scopes, parameter table); `exit_body` stores the callee variables; `stepinl` joins the stack check (`jit/osr.rs:342`); nothing consumes it yet, poison still on | nbody, nbodyf32, ret, mutscalar each at most +3% (1,977 / 916 / 1,972 / 1,978 Ir per step). **Over the bar on any probe: stop and report** (fallback to discuss: store only the callee variables live at each exit) |
| 2 | Ticket built in `execute`, consumed in `Site::call` and the body hook; the three release-mode checks; `dirty` and the poison removed | the 7 programs of section 1 at parity; the loud-failure test flipped; probes re-measured |
| 3 | Scalar places aliased; copy-in/copy-out removed | step_inline_place_resume at parity; mutscalar at most 1,978 |
| 4 | Matrix, defer, reeval and grow programs; the six new mutants; counters and firing gates; the switch-on parity axis in `corpus_parity` | all gates of section 6 green |
| 5 | Rewrite `inline-step.md` sections 2 and 4 | docs-truth gate green |

### Effort

About 250 to 400 lines plus tests, as estimated before; aliasing removes the copy-out code and the refusal is not
built. Three helper jobs: stages 1 and 2 (sonnet, the critical path); stages 3 and 4 (sonnet, can start once the
ticket type exists); stage 0 and the probe runs (haiku); stage 5 by the integrator.

### Risks

- Register pressure at exits (stage 1 measures it first, before anything else is built).
- A ticket left unconsumed is the one remaining internal error; it is a release-mode error at three points and
  pinned by `inlticketkeep`, and full switch-on parity shows it at once.
- Aliasing a scalar place changes the hoisting facts of the caller loop; measured in stage 3, with the
  substitution fallback of condition 2.

## Open questions for the integrator

1. Should the switch-on parity axis also run over the full interpreter corpus, beyond engine_parity?
2. Is the stack-check finding (`stepinl` missing from `jit/osr.rs:342`) to land on its own first, as a fix of the
   switch as it is today?

## 8. Stage 1 as built: shadow stores

Stage 1 records an exit's callee part (`CalleeExit` in `lower.rs`: the callee's variables in scope and their names)
without storing the variables in the exit block. Each definition of a callee variable (its `let`, an assignment, a
parameter binding, a `for` counter) stores the value to the variable's own spill-buffer slot where it is made, and a
reaching-definitions pass over the finished function keeps only the stores some exit with a callee part can see
(`src/interpreter/resolved/jit/shadow.rs`). Both lowering passes prune: pass A (`Mode::Analyze`) and pass B
(`Mode::Version`, the versioned unit with its fast and slow copies).

Dynamic cost, counted with a throwaway build that counts each kept store as it runs: 9.0 kept stores per step on
nbody, ret and mutscalar, and 2.25 on nbodyf32, with the fast copy's stores pruned.

### The check and its mutants

Debug builds, and release builds with the test switch `WJ_JIT_SHADOW_CHECK` (`--jit-shadow-check`, off by default),
check every exit with a callee part: the exit block also writes the variables' values at the exit next to the buffer,
and `execute` in `jit/osr.rs` compares the two first, failing with `internal: shadow store mismatch: <name>` (counter
`shadowcheck`). Programs: `tests/engine_parity/step_inline_shadow_*.wj`; `step_inline_shadow_passb.wj` lowers its unit
in pass B (its callee's row loop is versioned) and takes an exit inside the call there.

| mutant | pass | what it breaks | killed by |
|---|---|---|---|
| `dropstore` | A and B | an assignment's store is left out | the check (`step_inline_shadow_stale.wj`) |
| `reuseslot` | A and B | a callee variable gets the slot of the one bound before it | the check (`step_inline_shadow_two_live.wj`) |
| `dropkeptb` | B | the assignments' stores pass B's prune keeps are removed | the check (`step_inline_shadow_passb.wj`) |

The check is the only thing that kills them, and that is enough for stage 1: nothing reads a callee slot yet. An exit
with a callee part resumes before the call (from the caller's spills) or fails loudly, so no program output can differ
whatever the slots hold. The mutants run in debug builds only (`WJ_JIT_MUTANT` is compiled out of release builds), so
the release suite runs the check under the switch and the mutants stay in the debug-build gate.

**Requirement for stages 2 and 3.** Before resuming inside the callee uses the slots, `dropstore` and `reuseslot` (and
`dropkeptb`) must each be killed by program output: a program whose stdout or stderr changes when the slot is wrong,
with the check off.
