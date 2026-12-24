---
status: proposal
last_verified: 2d93178ae89f
---
# Stage 3: resume inside an inlined step call (build plan on current trunk)

> **Proposal: not implemented.** Design only; the mechanism is the approved resume ticket of
> [inline-exit.md](inline-exit.md) (sections 3 and 4). "Stage 3" is the step-loop plan's name, used by the error
> message; it covers stages 2 to 5 of inline-exit.md section 7.

## 1. Problem

With `WJ_JIT_INLINE_STEP=1`, an exit inside an inlined call can only resume at the call statement. Once the callee has
stored, running the call again would repeat the store, so the run stops with `internal: ... machine code left an
inlined call after it changed state`. Some programs in `tests/engine_parity/` stop this way, so the step inline cannot
be the default. What the inline is worth in instructions is the table in inline-exit.md section 6.

### The programs that stop

Measured with a release build whose `src/` is `39cea1059` (`src/interpreter/` is identical at `3acf96f1a`). Each stops
with the error at **both** default and eager hotness (`WJ_JIT_LOOP_HOT=0`), with one exit inside the call
(`calleeexit 1`). They are the ones found by running the interpreter corpus (`tests/engine_parity`,
`tests/f32_parity`, `tests/drift_corpus`, `tests/conformance`, `bench/interp`) with the switch on.

Exit sites: for a panic, the walker's location. For a program that finishes, the debug output does not name the exit
of an inlined call, so the line is the failed check of the same body's function unit with the switch off, at eager
hotness. Kinds: **trap** is a checked operation; **deopt** is a fallible helper handing back to the closures.

| program | walker | exit: line, kind | committed before the exit | live callee state (no `for` counter or struct `let` in any) | what makes it exact |
|---|---|---|---|---|---|
| `step_inline_trap_after` | panic | 9, trap (divide) | the `v[i] += 1` loop | `v` mutated handle, `k` by value; `i` | ticket and path |
| `jit_fnunit_trap_glue` | panic | 10, trap (divide) | the first loop's stores | `xs`, `calls` mutated handles; `c`, `i` | ticket and path |
| `jit_fnunit_trap_loop2` | panic | 14, trap (divide) | first loop, `xs[0] =`, earlier second-loop turns | same handles; `c`, `i`, `z`, `j` | path into the second loop |
| `jit_fnunit_trap_oob` | panic | 14, trap (bounds) | as above | same handles; `c`, `i`, `z`, `j` | path into the second loop |
| `jit_loop_defer_trap` | panic | 12, trap (bounds) | first loop, earlier second-loop turns | same handles; `c`, `i`, `j` | path into the second loop |
| `step_inline_shadow_trap_locals` | panic | 11, trap (divide) | the `xs[0] =` store | `xs` handle, `k`, `t` by value; `base`, `q`, `r` | parameter table; shadow stores (the locals are printed) |
| `jit_fnunit_alias` | finishes | 16, deopt | `b.push` (`a` and `b` are one vector) | `a`, `b` mutated handles; `i` | both parameters are `Ref`s to one cell |
| `jit_hoist_scalar_store` | finishes | 28, deopt (inline-exit.md named line 27 at `3383f7a8d`) | `cs[i].a +=`, `w[j] =`, `bytes[j] =` of the iteration | `cs`, `w`, `bytes`, `fw` mutated handles; `i`, `j` | path into the nested loop |
| `step_inline_shadow_loop` | finishes | 11, deopt | `xs.push` | `xs` handle, `n` by value; `acc`, `j` | parameter table; shadow stores |
| `step_inline_shadow_passb` | finishes | 25, deopt | the row loop's stores, `xs.push` | `bs`, `xs` handles, `s` by value; `v`, `n`, `i`, `r` | shadow stores of pass B |
| `step_inline_shadow_reach` | finishes | 9, deopt | `xs.push` | `xs` handle, `k`, `t` by value; `base`, `w`, `r` | parameter table; shadow stores |
| `step_inline_shadow_stale` | finishes | 14, deopt | `xs.push` | `xs` handle, `s` by value; `v`, `r` | shadow store of the branch's assignment |
| `step_inline_shadow_two_live` | finishes | 9, deopt | `xs.push` | `xs` handle, `s` by value; `p`, `q`, `r` | one slot per variable |

The ticket is expected to fix every row. That is a claim until gate 1 shows it. The test
`shadow_stores_hold_every_callee_value_an_exit_needs` (the six `step_inline_shadow_*` programs, which today asserts
the loud error) flips to walker parity with `inlresume > 0`.

None of these programs has a `for` counter, a struct `let`, a narrow integer, an `f32` or a scalar place parameter
live at its exit. The new programs of section 4 cover those.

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

### Inlines nested in a step callee

With the switch on, a step callee can contain an inlined pure function or pure method. `step_inline` refuses only
inside a frame, but `pure_call` and `lower_struct::inline_call` check only the depth limit. Confirmed by probe: a
callee that stores and then calls a dividing helper reports both `inlines a step call` and `inlines a pure helper
call` (a method: `inlines method calls`), and stops with the error at both hotness levels. (On `3acf96f1a` pure
helpers are inlined only with the switch on; default-on is pending on branch `interp-inline-pure-default`.) So the
sentence in inline-exit.md that any call refuses the step inline does not hold for these two.

Rules:
- The callee's scopes are `frames[0]..frames[1]` only (to the end when there is one frame). Today `callee_exit` takes
  everything from `frames[0]`.
- The callee path stops at the callee statement that contains the nested call. `inline_body` lowers a helper without
  extending the statement path, so this needs no new code.
- After the resume the closures run that statement with the real call, so a trap in the helper reports the helper's
  frame. The ticket is already taken by then.

### Also to carry

- **Early `return`** (`inl_return`): a `return` run by the closures after the resume must end the callee only.
- **Expression arguments** are values: they come from the buffer and are never evaluated again.

### Build order

Each commit lands with its gates and mutants. A mutated scalar parameter is copy-in/copy-out until C3, and resuming
there would lose the callee's write (inline-exit.md condition 2), so C2 does not resume such calls.

| commit | content | gates and mutants landing with it |
|---|---|---|
| C0 | no `src/` change: commit the `nbody`, `nbodyf32`, `ret` and `mutscalar` probe programs and `measure.wj` in `bench/interp/probes/` (`ret` and `mutscalar` rebuilt from their definitions in `interp-step3-resume.md` at commit `af6eeb2dc`), and record the base in `base.tsv` | section 5 base. Stage 1's +3% Ir bar has no recorded result (commit `f709abd71` and inline-exit.md section 8 give kept-store counts only); C0 measures it: `bench/interp/probes/stage1-ir.tsv`, every row under the bar |
| C1 | parameter table, nested-scope rule. Nothing consumes them | **No behavior change:** per-program list over the interpreter corpus, switch on and off, equal to the parent byte for byte on stdout, stderr and status, today's errors included. **Table checked before use:** `WJ_JIT_SHADOW_CHECK` also writes each parameter's value at the exit and compares it with what the table would build (counter `paramcheck`, the number of cells compared: non-zero on every program of section 1 whose callee takes a scalar, a place or a struct, asserted per program against an explicit list of programs and the count each must reach; the six `jit_*` programs have 0, because their inlined step calls take handles only, and `jit_hoist_scalar_store.wj` has 0 only because the stage-3 error ends it at the first exit, before `overrun` (a by-value `int`) runs, so its count changes when C2 lets it continue). The oracle is built from the callee's declared parameters, looked up in its parameter scope at the exit (the binding's kind, and each cell's variable and type), not from the table's own entries: the check requires exactly one table entry per parameter, of the matching kind and with the same number of cells (field by field for a struct), and names the parameter when it has no entry or an entry matches no parameter; a mutant is killed when the debug build's stderr shows the mismatch in place of the loud error, and counts as reached when `calleeexit > 0` (`paramcheck > 0` for the table rows). Mutants killed by that check, on the matrix program: `inlstructfield`, `inlwidth`, `inlf32as64`, `inlplacecell` (a place parameter's cell is the caller's variable), `inlfieldcell` (a struct's last field cell dropped), `inlentry` (one by-value scalar's entry dropped) and `inlmissingparam` (a declared parameter the callee's parameter scope does not bind; the check names it instead of skipping it); by the nested-frame assertion: `inlpurepath` (test below) |
| C2 | callee path (`CalleeExit::path`, added with its reader), ticket and resume, **only for calls with no scalar place parameter**. Calls with one keep today's behavior exactly | a test that the callee path names the statement the exit is in; every program of section 1 at parity; the loud-failure tests flip. `step_inline_mutscalar_trap` stays at parity, and new `step_inline_place_poison.wj` (place parameter, store, exit) still gets the loud error with `inlresume 0`. The `inldirty` row moves to that program. `corpus_parity` (`tests/interpreter_engine_parity_test.rs`) gains the switch-on axis, with `step_inline_place_poison.wj` as its only expected-error entry. All mutants of section 4 except the place ones |
| C3 | scalar places aliased, copy-in/copy-out removed, the C2 exclusion lifted | `step_inline_place_poison.wj` flips to parity and its expected-error entry in `corpus_parity` is deleted; `inlplacenone`, `inlplacetwice`; retire `inlnocopyout`, `inlparamalias`; the `mutscalar` probe bar |
| C4 | remove `dirty`, `note_commit`, `poison_if` | retire `inldirty`; update `STEP_MUTANTS` in `tests/interpreter_jit_inline_step_test.rs` (about line 415); rewrite `inline-step.md` sections 2 and 4 |

C1 check (opt-in, any C-step: `wj run --allow process --allow 'fs.read=**' bench/interp/probes/corpus.wj -- <parent wj> <new wj>` from the repository root; the binaries are arguments, none is in the repo), run on `0cebb3a70` against the C0 head `8bbb5f0ab` (release builds of both): the 390 programs of the interpreter corpus (389 and `corpus.wj` itself), each at default and eager hotness with `WJ_JIT_INLINE_STEP` off and on, 1560 runs, exit code, stdout and stderr equal byte for byte in every one (0 differences); the count of runs that exited 0 with output is printed (`real_runs`) and must be at least half. `corpus.wj -- --self-test <wj>` compares a binary with itself plus `WJ_JIT_DEBUG=1` and must find differences.

## 3. What must stay bit-exact

The reference is the tree walker, which the compiled-code parity suites tie to `wj run` without `--interpret`. This
stage changes only the interpreter. On every path through a resume:

- stdout, stderr and exit status, including panic message, location, backtrace and the failing frame's printed locals,
  also a local that is never read again (`step_inline_shadow_trap_locals`: `q` is never read and the walker prints it);
- each store, push and print happens once, in walker order; argument expressions are evaluated once;
- every integer keeps its declared width and overflow behavior; `f64` keeps its bits; `f32` (held as `f64` bits in
  machine code) comes back as `f32` with the same value. For NaN the claim covers quiet NaNs only: the trip through
  `f64` may quiet a signaling NaN;
- a mutated parameter is the caller's place: the caller sees each write, once;
- the recursion limit trips at the same depth.

## 4. Gates and mutants

1. Corpus with the switch on equals the walker and equals switch off, as a per-program list at default and eager
   hotness, with no skip list and no `after it changed state`. Enforced from C2 by `corpus_parity` (C2 allows the one
   expected error of `step_inline_place_poison.wj`; none from C3).
2. Compiled-code parity, `engine_parity`, `fast_paths`, `jit_inline_step` green.
3. Counter `inlresume` non-zero on every program of section 1, zero on nbody; `nofast-inlresume` brings back today's
   error.

**Output kill** below means: the baseline run has `inlresume > 0`, and the mutant's stdout differs, its exit status is
equal and its stderr has no `internal:`. Mutants run with the shadow check off, in debug builds. New programs are in
`tests/engine_parity/`. These are predictions until the programs run.

| mutant | change | program | killed by |
|---|---|---|---|
| `inlrestart` | resume at the call and run it all again | `step_inline_resume_grow.wj` | output (longer vector) |
| `inlnospill` | the callee's variables are not stored | `step_inline_resume_matrix.wj`, `i64`, `f64` rows | output |
| `inlreeval` | argument code runs again | `step_inline_resume_reeval.wj` | output |
| `dropstore` | an assignment's store is left out | `step_inline_shadow_stale` | output (`v` comes back as -1) |
| `reuseslot` | two variables share a slot | `step_inline_shadow_two_live` | output (`p` comes back as `q`) |
| `dropkeptb` | pass B drops the kept stores | `step_inline_shadow_passb` | output (`v` is stale) |
| `inlpathnext` | resume at the statement after the exiting one | `step_inline_shadow_reach` | output (one add missing) |
| `inlforreset` | the `for` counter comes back as 0 | `step_inline_resume_for.wj` (`for i in 2..6`, push then read) | output (extra pushes) |
| `inlforend` | the `for` end comes back as 0 | same | output (loop ends early) |
| `inlresumeret` | a `return` after the resume also ends the caller | `step_inline_resume_return.wj` | output |
| `inlstructfield` | two fields of a restored struct are swapped | matrix struct row (`p.x * 10 + p.y` after the exit) | output |
| `inlwidth` | an `i32`/`u8` comes back as `i64` | matrix width row, `a.wrapping_add(1)` after the exit | output. The walker wraps; not yet checked that machine code lowers the call inside a callee. If it does not: `a + 1`, killed by exit status (walker panics, mutant does not) |
| `inlf32as64` | an `f32` comes back as `f64` | matrix `f32` row, `x * 3.0` stored to a `Vec<f64>` | output (the walker's two widths print differently) |
| `inlplacenone` | the caller's place variable is not spilled | `step_inline_place_resume.wj` | output |
| `inlplacetwice` | the exit-time value is written again after the call | same | output |
| `inlpurepath` | callee scopes include nested frames' | `step_inline_resume_helper.wj` | **debug check only** (see below) |

`inlpurepath` cannot be killed by output: a nested inline's variables have no callee slot (`inline_body`, `pure_call`
and `inline_call` bind them all with `NO_SLOT`), so a ticket that wrongly lists them restores nothing from them. The
check asserts that no entry of a `CalleeExit` belongs to a nested frame.

The check and its test land in C1:
- **Where it runs:** with the shadow check, so in debug builds and in release builds under `WJ_JIT_SHADOW_CHECK`. It
  runs before the loud error or the resume, and fails with `internal: callee exit lists a nested frame's variable:
  <name>`. The mutant is debug-only, like the others.
- **Killing test:** a row in `SHADOW_MUTANTS`, run by `every_shadow_store_mutant_changes_a_program`: `inlpurepath`
  on `step_inline_resume_helper.wj`. A method program was dropped: a method call in a callee statement is not lowered
  (`not inlined: MethodCall`), so no method can be a nested frame yet. The mutant's stderr must contain that
  `internal:` text.
- **Reach:** the baseline has `calleeexit > 0`, `stepinline > 0`, and `inlinepure > 0`. The nested callee has a `let` that is live at the exit, so the mutant has a variable to list.
- **Release:** the program joins the list in `the_shadow_check_switch_checks_every_exit_inside_an_inlined_call`,
  which asserts no `internal: callee exit lists`.

From C2 the two programs are also parity gates (`inlresume > 0`, trap inside the helper, stderr equal to the walker).

The matrix, grow, reeval, place and defer programs are the ones inline-exit.md section 4 specifies.

### Ticket checks

The three release-mode checks name their point in the error. Each has a mutant whose expected outcome is that error,
on `step_inline_shadow_two_live`:

| check | mutant | change |
|---|---|---|
| 1, `Site::call` finds a ticket that does not match | `inlticketwrongbase` | the ticket records another frame base |
| 1 | `inlticketwrongsite` | the ticket records another call site |
| 1 | `inlticketwrongcallee` | the ticket records another callee |
| 2, ticket still present after `resume` returns | `inlticketskip` | `Site::call` ignores the ticket |
| 3, ticket present on entry to `execute` | `inlticketleak` | as `inlticketskip`, with check 2 off |

`inlticketleak` runs at eager hotness. The expected `execute` is the first one after the skipped ticket: `mix`'s own
function unit (`enter_body`), entered from the call that `resume` runs through the closures. This comes from reading
`enter` and `enter_body`, not from a run. The check 3 error names the unit's site, and the test asserts it is in `mix`.

The three wrong-value mutants show that each key field is compared. A mutant that only drops a comparison has no
witness program: between the exit and the consuming `Site::call` no program code runs (no argument is evaluated), so
no other call can be offered the ticket. A recursive caller that exits at several depths is added as a parity
program.

### Recursion limit

A variant of the program in `an_inlined_step_call_checks_the_depth_as_the_call_does` whose `touch` pushes and then
reads, so that shallow levels resume (`inlresume > 0`) and the deepest level still refuses at `touch(xs)` with the
walker's error. `stepinlnoroom` stays.

## 5. Performance budget

Bars are ratios to the parent commit of each build commit, at the sizes of `bench/interp/scaling/sizes.toml`.
**Ir cells apply separately at 1x and 10x; time cells apply separately at 1x, 10x and 100x.** Ir is callgrind's total
for the run (100x is too slow under callgrind). Time is steady time, interleaved with the base: the median of 9 runs per
binary for the cells at 10x and 100x and the 1x cells whose committed time is 100 ms or more, the median of 3 for the
other 1x cells. The time bar is 5%, or 1 + 3 x the cell's spread when that is larger, and never more than 1.15. A cell
under 100 ms (a short cell) fails only when it is over both its bar and base + 5 ms.

Superlinear check, per kernel and switch setting: let `r` be `work` at 100x divided by `work` at 10x (3 to 10,
depending on the kernel). If time at 100x is more than 1.2 x `r` times the time at 10x, flag it and take the 100x Ir
for that kernel.

`wj run --allow process --allow 'fs.read=**' bench/interp/probes/kernels.wj -- <parent wj> <new wj>`, from the repository
root, runs these cells, fails on one over its bar and prints the flag.
The cells measured at C0's base are in `bench/interp/probes/kernels-base.tsv`.
Ir is not exactly repeatable (three recordings of the same build differ by up to 2.4% at 1x, `structs` off, and 0.9% at
10x, `structs` on). So an Ir cell (1x and 10x; 100x has none) is the median of 3 runs per binary, and its bar is the
larger of the one in the table below and 1 + 3 x its spread, the spread being the `spread_ppm` column of that file,
measured over three recordings. A time cell has a spread too: the second-largest distance from 1.0 of the cell's ratio in five
or more runs of the base build against itself (the largest run is dropped, so no one run sets a bar) (`kernels.wj -- <wj> <wj> --time-only`), kept in the `time_ns` rows. A cell of 100 ms
or more whose spread would need a bar over 1.15 fails the gate and the merge ("spread over cap, re-record"); none of the
re-recorded cells does. Four short cells (2 to 6 ms) have a spread that would need a bar over 1.15 (over 50000 ppm: `closures` off at 1x 65000,
`hashmap` off at 1x 58000, `structs` off at 1x 75000 and on at 1x 52000; `loop5m` off at 100x is 3000); they are held to the cap of 1.15 and to +5 ms, whichever is the looser.
An Ir cell has a cap too: no Ir bar is over 1.08 (a spread over 26666 ppm), and a cell that would need more fails the
gate and the merge ("spread over cap, re-record"). The cap admits the worst committed cell, `structs` off at 1x (spread
23922 ppm, bar 1.0718), which is too wide to see a change of 7% there.
`kernels-base.tsv` is not edited by hand: its header gives the `--merge-spreads` command, and the raw recordings are in
`bench/interp/probes/record/`. A spread above the committed one needs `--allow-raise-ir REASON` or `--allow-raise-time
REASON`, by kind; the header lists each raised cell with its kind and reason. The 27 Ir raises of the first re-record
and this one's 17 time raises (against the base of 8bbb5f0ab; each time raise lists the five per-run distances in the header, which
`--merge-spreads` writes itself) have two causes. The Ir ones are because the second set of three recordings of the same binary varies more in Ir than the
first (`sieve` on at 1x: 172.98M, 173.09M and 171.28M, against 171.27M to 171.36M); the cause is not known. The time ones
are because the A/A spread is now the second-largest of five quiet runs, not the largest of three, and several cells (mostly
short ones, 2 to 9 ms) vary by more than the earlier three runs showed.
The fixtures are in `bench/interp/probes/fixtures/` with a manifest, run by `fixtures.wj -- <wj>`; `red-runs.txt` holds
the transcript. Their boundaries are exact: the time cap 1.149 and 1.151, +4.9 ms and +5.1 ms, the Ir cap at 26666 and
26667 ppm, the time spread cap at 50000 and 50001 ppm.

Wall time: the full gate run (3 Ir runs per binary and cell at 1x and 10x, with the time cells) took 2458 s (41 min) under
the sampling rule before the 9-sample rule; a time-only run of one binary takes about 316 s and a time-only A/A about
640 s under it. A full run under the 9-sample rule has not been timed.
Open items: why the 1x and 10x Ir counts vary is not yet known (callgrind variance, not measured); the `structs` 1x Ir bar
is 7.2% off (spread 23922 ppm; 0.5% on) and so too wide to catch a small change there.

| kernel | Ir, switch off | time, switch off | Ir, switch on | time, switch on |
|---|---|---|---|---|
| nbody | 1.005 | 1.05 | 1.03 | 1.05 |
| nbodyf32 | 1.005 | 1.05 | 1.03 | 1.05 |
| ecsf32 | 1.005 | 1.05 | 1.03 | 1.05 |
| vecpass | 1.005 | 1.05 | 1.01 | 1.05 |
| closures | 1.005 | 1.05 | 1.005 | 1.05 |
| fib30 | 1.005 | 1.05 | 1.005 | 1.05 |
| hashmap | 1.005 | 1.05 | 1.005 | 1.05 |
| loop5m | 1.005 | 1.05 | 1.005 | 1.05 |
| sieve | 1.005 | 1.05 | 1.005 | 1.05 |
| strings | 1.005 | 1.05 | 1.005 | 1.05 |
| structs | 1.005 | 1.05 | 1.005 | 1.05 |

The four probes also have absolute bars in Ir per step, with the switch off and on: the `bar` column of
`bench/interp/probes/base.tsv`, which is 1.03 x the base measured there. They replace the bars of inline-exit.md
section 6, whose base is out of date: C0's base is about 36% below that table's "on today" column (nbody 1,222
against 1,920), already so at 43172254b (1,201), after the loop bounds and overflow check removals that followed its
measurement at 3383f7a8d (2cfafd5af, e9f3eacfd, f0ff7c606, 01aa1b154; not bisected). Rows: 1,222 is `nbody` switch 1
in `bench/interp/probes/base.tsv`; 1,201 is `parent_ir_per_step` of `nbody` switch 1 in
`bench/interp/probes/stage1-ir.tsv`; 1,920 is `nbody` "on today" in inline-exit.md section 6. `bench/interp/probes/measure.wj -- <wj>` (run the same way) fails when a probe is over its bar, when
`stepinline` differs from the switch, or when the output differs between switch off and on. Run it on every build
commit.

The method is part of the gate, because without it the numbers move by more than the 3% margin:
- every measured run gets a fresh copy of the program (`wj` caches a run by path);
- runs start in a temp directory (inside a compiler checkout, a `wj` built from other sources hashes them again when
  its cached verdict is over 60 s old);
- `measure.wj -- <wj> record` measures twice and fails, writing no rows, unless the two passes agree within 0.5%;
- `record` takes only a release build whose stamped commit equals `--source-sha` and whose source key equals that of
  a clean checkout of that commit, and writes no rows when a bar would rise without `--allow-raise <reason>`.

`mutscalar` is the bar for C3, because aliasing changes the caller loop's hoisting facts. C3 is only expected to stay
under the bar, not to improve it: in the base, `mutscalar` already costs about what `nbody` does. Over the bar, the
fallback is inline-exit.md condition 2's substitution (keep copy-in/copy-out and store the parameter into the
caller's spill entry at the exit).

The risk to the switch-off columns is the ticket test in `Site::call`, which every closure call runs. If a call-heavy
kernel exceeds its bar, the test is installed only in the call closures of statements a step loop recorded. That
fallback has its own gate: mutant `inlticketnosite` (a recorded statement gets no test) must raise check 2. The risk
to the switch-on columns is register pressure from variables kept for exits. Over budget on any cell: stop and report.

## 6. Out of scope

Callees with return values or `defer` stay refused, and so does any call other than an inlinable pure function or pure
method. Making `WJ_JIT_INLINE_STEP` the default is a separate decision after this lands.

**C1 notes.** `CalleeExit` has no `path` field yet: C2 adds it together with its reader and a test that it names the statement the exit is in (an unread field would need a dead-code allow, which the architecture gate refuses). The release test asserts that no run prints `internal: callee exit lists`.
