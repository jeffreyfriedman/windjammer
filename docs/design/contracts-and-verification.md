---
status: proposal
last_verified: fa2277abf
---
# Contracts and verification: one spelling, four tiers

> **Proposal: not implemented.** This page designs contracts (`@requires`, `@ensures`, `@invariant`, `@decreases`), their run-time, generated-test and compile-time (SMT) tiers, and the check elision that proofs allow. Section 0 states what exists today, with file references; everything else is proposed, and every command, flag, setting, package and diagnostic it names is a plan, not current behavior.

Related: [ADR-0002](../adr/0002-local-mutability.md) (explicit `let mut`), [ADR-0017](../adr/0017-semantic-ir-for-all-backends.md)
(one semantic layer), [ADR-0021](../adr/0021-effects-and-capabilities.md) (effects as facts), [ADR-0030](../adr/0030-interpreter-rejects-what-rustc-rejects.md)
(interpreter equals compiled), [ADR-0036](../adr/0036-runtime-errors.md) (run-time reports), [ADR-0037](../adr/0037-agent-cost-levers.md)
(agent cost, pilots), [ADR-0039](../adr/0039-stdlib-one-way.md) (one correct way), [ADR-0042](../adr/0042-windjammer-owned-diagnostics.md)
(diagnostics), [optimizer passes](../optimization/PASSES.md) (P10, the first proof-based check removal), the
[interpreter soundness notes](interp-soundness/README.md).

The owner's questions, answered in one place:

- **How do agents use it?** Write the contract first, then the body. Every failure, at run time or from the prover,
  comes back as a concrete failing input in JSON, which an agent can turn straight into a test. The language model
  proposes loop invariants and the solver accepts or refuses them, so a wrong guess never becomes a wrong program.
  Contracts are the interface between agents and the compact context an agent reads instead of whole files
  (section 6).
- **Does it help compilation or performance?** Performance, yes: a proven fact removes a run-time check from the
  generated code. Windjammer keeps overflow checks in release builds, so removing them pays off here more than it would
  in Rust, and it is what lets loops with arithmetic vectorize. Compilation gets slower when proving is on, so proving is
  opt-in, cached per function, parallel, bounded, and off by default (sections 4 and 5).
- **Compile time or only run time?** Both. Every contract is checked at run time in the interpreter and in debug builds.
  The decidable part is proven at compile time by an SMT solver, and those checks then disappear. Whatever the prover
  cannot settle stays a run-time check, and the diagnostic names the tier that applied (section 3).

## 0. What is true today

| Fact | Evidence |
|---|---|
| `@requires`, `@ensures` and `@invariant` are compiler decorators, alongside `@pure` and `@uses` | `src/decorator_registry.rs:44`, `src/decorator_registry.rs:48` |
| Decorators parse on items only (functions, structs, trait members), not on statements | `docs/windjammer.ebnf:21`, `docs/windjammer.ebnf:67`, `src/parser/function_parser.rs:32`, `src/parser/struct_parser.rs:73` |
| The Rust backend turns `@requires(e)` into a call at function entry, `@ensures(e)` into a check on the captured result, and a function-level `@invariant(e)` into a check after the body | `src/codegen/rust/function_wrapping_generation.rs:373`, `src/codegen/rust/function_wrapping_generation.rs:479` |
| `@ensures` finds `result` by replacing the text `result` in the generated Rust, so a parameter named `result_floor` becomes `__result_floor`, a name that does not exist, and the generated Rust does not compile | `src/codegen/rust/function_wrapping_generation.rs:500`; reproduced with `wj build --no-cargo` on this commit |
| The interpreter ignores all three decorators: `@requires(x > 0)` with `abs_pos(0)` prints `0` and exits 0 interpreted, while the generated Rust calls `windjammer_runtime::test::requires(x > 0, ..)` on entry | no reference to `DecoratorKind::Requires` under `src/interpreter/`; `docs/spec/attributes.md:7` (unknown attributes are ignored by the core) |
| Two run-time copies of the checks exist | `crates/windjammer-runtime/src/test.rs:432` and `crates/windjammer-runtime/src/contracts.rs:71` |
| A shipped example states a false postcondition: `@ensures(result > 0)` on `abs`, which fails for `0` | `examples/decorator_syntax_examples.wj:105` |
| `@property_test` draws inputs with `rand::random`, with no link to any contract and no shrinking | `src/codegen/rust/function_wrapping_generation.rs:229`, `src/codegen/rust/function_wrapping_generation.rs:239` |
| Integer overflow panics in every mode, release builds included; opting out is explicit | `docs/spec/numeric.md:28`, `docs/spec/numeric.md:30`, `src/config.rs:183`, `src/bin/wj_cli_args.rs:42` |
| An out-of-range index panics | `docs/spec/numeric.md:260` |
| Release builds already drop an overflow check when a narrow proof covers it (P10, `while i < B` counters), and mutants guard that proof | `docs/optimization/PASSES.md:138`, `src/optimizer/passes/bounded_counter.rs:1` |
| LLVM already removes most bounds checks in the measured index kernels, so turning index loops into iterators bought nothing | `docs/optimization/PASSES.md:170` |
| The interpreter's JIT removes row bounds checks it proves cannot fire, and refuses whenever it is unsure | `src/interpreter/resolved/jit/bounds_elide.rs:1`, `src/interpreter/resolved/jit/hoist.rs:1` |
| Effects are inferred per function as facts; `@pure` declares an empty effect set and is checked | `src/ir/effect_facts/mod.rs:1`, `src/ir/effect_facts/analysis.rs:496` |
| Solver widths are published as facts on the IR for backends to read | `src/ir/numeric_facts.rs:1` |
| `unwrap` is being removed; `expect(why)` is the canonical way to say a value must be present | `docs/adr/0039-stdlib-one-way.md:270` |
| Machine-readable diagnostics exist: `wj check --json` (schema v2) and `wj run --error-format json` (the run-time report, with `stack` and `locals`) | `docs/diagnostics-schema.json`, [ADR-0036](../adr/0036-runtime-errors.md) |

So the spelling exists, but its meaning is split. Only one backend checks it, that backend checks it by rewriting
text, and the interpreter does nothing. Stage 1 below fixes that before adding anything new.

## 1. Goals and non-goals

**Goals.**

1. **Agent-written code is the primary audience.** A contract is a few tokens that pin down the meaning of a
   function. An agent can write it, read it, check it and hand it to another agent.
2. **Low annotation burden.** Contracts are optional everywhere. A program without them behaves exactly as today. Facts
   the compiler can infer (effects, non-negativity of a counter, `len` bounds after a `push`) are never asked for.
3. **One spelling** (ADR-0039). Each kind of contract has one form, and the forms that exist today keep their names.
4. **The same meaning in every engine** (ADR-0030). A contract that fails interpreted fails compiled, with the same report.
5. **Never unsound.** A check is removed only when it is proven. A timeout, a missing solver or an unsupported construct
   always falls back to checking at run time. Nothing in the language says "assume".
6. **Light builds** (see [build speed](build-speed.md)). With proving off, which is the default, the cost is the cost of
   parsing a few expressions. With proving on, results are cached, run in parallel and bounded.

**Non-goals.**

- Full functional verification of arbitrary programs. There are no ghost variables, lemmas or proof blocks in this
  design. Where a proof needs them, the contract stays a run-time check (open question 7).
- Verifying floating-point math, concurrency or I/O. These stay run-time checks.
- Requiring a solver. The compiler builds and runs every program without one.
- Writing contracts in a second language. Specs are Windjammer expressions.

## 2. Syntax

Every contract is a decorator whose argument is an ordinary Windjammer `bool` expression. The decorator grammar
already exists (`docs/windjammer.ebnf:67`). The only grammar change is to allow decorators in front of loop
statements.

| Contract | Where | Form | Names in scope |
|---|---|---|---|
| Precondition | function, method | `@requires(e)` | parameters, `self` |
| Postcondition | function, method | `@ensures(e)` | parameters, `self`, `result`, `old(e)` |
| Loop invariant | `while`, `for`, `loop` | `@invariant(e)` before the loop | everything in scope at the loop head, `old(e)` |
| Type invariant | `struct` | `@invariant(e)` before the struct | `self` and its fields |
| Termination measure | recursive function, loop | `@decreases(e)` | parameters (function), locals (loop) |

Rules:

- **`result`** names the return value inside `@ensures` and nowhere else. It is a contextual name, not a keyword, and it
  is resolved on the syntax tree, never by text substitution.
- **`old(e)`** is the value of `e` at function entry. It is allowed only in `@ensures` and in loop invariants, and `e` may
  mention only parameters marked `edit` (the parameter marker planned for 0.50.0) or `edit self`. For a parameter the
  function cannot change, `old(x)` always equals `x`, so it is refused: one spelling means one meaning.
- **Spec expressions are effect-free and write-free.** Their effect set must be empty (the ADR-0021 facts, the same
  check `@pure` gets today), they must not write any variable or field, and they may call only functions that meet the
  same rule. Such functions are found by inference, so `@pure` is optional. A spec that breaks this rule is a compile
  error in every tier, because removing its check in a release build would otherwise change what the program does.
- **Quantifiers are the standard library's sequence methods** over an integer range: `(0..n).all(|i| v[i] >= 0)` and
  `(0..n).any(|i| v[i] == x)`. They run as written at run time. The prover reads `.all` and `.any` over a range as "for
  all" and "there exists". No separate `forall` syntax is added.
- **Several contracts of the same kind** are joined with "and", in source order. Run-time checks evaluate them in that
  order and report the first one that fails.
- **Removal row.** A function-level `@invariant` (today a check after the body) means the same thing as `@ensures`, so it
  is removed: `wj fix` rewrites it to `@ensures`, and the error names the replacement. `@invariant` then has two
  meanings only by position: on a struct, a type invariant; before a loop, a loop invariant.
- **One run-time entry.** The duplicate run-time helpers (`crates/windjammer-runtime/src/test.rs:432`,
  `crates/windjammer-runtime/src/contracts.rs:71`) become one internal module. User code never calls them; the decorators
  are the only spelling.

### Worked examples

Integer bounds and a result relation:

```wj
@requires(lo <= hi)
@ensures(lo <= result && result <= hi)
fn clamp(x: int, lo: int, hi: int) -> int {
    if x < lo { lo } else if x > hi { hi } else { x }
}
```

A loop with an invariant and a measure. This is the shape the prover handles completely:

```wj
@requires((1..v.len()).all(|k| v[k - 1] <= v[k]))
@ensures(result < 0 || v[result] == key)
fn binary_search(v: Vec<int>, key: int) -> int {
    let mut lo = 0
    let mut hi = v.len()
    @invariant(0 <= lo && lo <= hi && hi <= v.len())
    @decreases(hi - lo)
    while lo < hi {
        let mid = lo + (hi - lo) / 2
        if v[mid] == key { return mid }
        if v[mid] < key { lo = mid + 1 } else { hi = mid }
    }
    -1
}
```

An `edit` parameter and `old`:

```wj
@requires(amount > 0)
@ensures(account.balance == old(account.balance) + amount)
fn deposit(edit account: Account, amount: int) {
    account.balance += amount
}
```

A type invariant:

```wj
@invariant(self.used <= self.capacity)
struct Page {
    capacity: int,
    used: int,
}
```

Option and Result in specs, using the forms that already exist:

```wj
@ensures(result.is_some() == (0 <= i && i < v.len()))
fn get_at(v: Vec<int>, i: int) -> int? { ... }
```

## 3. Semantics by tier

Every contract is in exactly one tier for a given build, and the diagnostic and the `--json` output name that tier.

| Tier | Name | When | What a failure does |
|---|---|---|---|
| T0 | **checked** | interpreter, debug builds, and release builds by policy | the program stops with a contract report (below), exit 101, as for any panic |
| T1 | **tested** | `wj test` | a generated case fails with its shrunk input, written as a regression case |
| T2 | **proven** | `wj check` and `wj build` with proving on | proven: no run-time check remains. Refuted: a compile error with a counterexample. Unknown: falls back to T0, with the reason |
| (T0 in release) | **release policy** | `wj build --release` | see below |

### T0: checked at run time

- **Order.** `@requires` is checked on entry, before the body. `@ensures` is checked on every return path, with the
  `old(e)` snapshots taken on entry. A loop invariant is checked before the first evaluation of the condition and at the
  end of every iteration. `@decreases` is checked on every iteration and every recursive call: the measure must be
  non-negative and must strictly drop. A type invariant is checked after every struct literal of the type and on exit
  from every function that writes a value of the type through `edit`.
- **Blame.** A failed `@requires` points at the caller's call site, because the caller broke the contract. Every other
  contract points at the function that broke it.
- **The report** follows ADR-0036: the contract kind, the expression as written, the values of the names it mentions
  (the `locals` of the JSON report), and the tier (`checked`). The interpreter and the compiled build print the same report.
  Stage 1 gates this as a parity case.
- **Snapshot cost.** `old(e)` copies `e` on entry only when `e` is a value the body can change. For heap values the copy
  costs the size of the value; section 3, release policy, says when that copy is skipped.

### Release policy

Proposed default for `wj build --release`: **every `@requires` stays checked, and type invariants are checked at the
boundary of `pub` functions; `@ensures`, loop invariants and `@decreases` are not compiled in.** A proven contract
costs nothing in any build. Packages choose differently with a proposed `wj.toml` key, `[build] contracts = "all" |
"requires" | "off"`. That key works the way `overflow_checks` works today (`src/config.rs:183`).

Why `@requires` stays checked: a proof inside a function assumes its `@requires`. In release builds, that assumption is
what lets the compiler remove other checks (section 4), so it must hold for every caller, including callers nobody
verified. Checking at entry is what makes the assumption true. For a function whose every call site is proven to meet
the precondition (a non-`pub` function in a fully proven package), the entry check is proven too, and it goes away.

### T1: generated tests and fuzz cases

`wj test` builds a generator for each function that has contracts:

- **Inputs satisfy `@requires`.** For the decidable subset, the solver produces boundary inputs that satisfy the
  precondition: smallest, largest, equal endpoints, empty and one-element collections, and values next to every literal
  in the contract. Random inputs fill the rest, and inputs that violate the precondition are filtered out.
- **The oracle is `@ensures`** together with every T0 check inside the call.
- **Shrinking.** A failure is reduced to a minimal input and written as an ordinary test case next to the function's
  tests, so it stays as a regression case.
- **Fuzzing.** The same generator feeds a coverage-guided loop for long runs (a proposed `wj test --fuzz`). The repo's
  existing `fuzz/` targets cover the compiler itself; this mode is for user programs.
- `@property_test` keeps its name. Its random generators (`src/codegen/rust/function_wrapping_generation.rs:239`) are
  replaced by the contract-driven generator, so there remains one way to say "test this property".

### T2: proven at compile time

The prover verifies each function on its own: the body against its own contracts, with each call replaced by the
callee's contracts. A function proves `@requires` at each call it makes, and assumes `@ensures` after the call
returns. Editing a body therefore re-proves only that function (section 5).

**What it proves (the decidable or well-supported subset):**

- linear integer arithmetic on `int` and the fixed widths, with overflow obligations at each operation;
- index bounds (`0 <= i < len`), `len` arithmetic, ranges, slices;
- `Option` and `Result` as algebraic data types: `expect`, `?`, `??` and `match` exhaustiveness on values whose
  variant is known;
- structs and enums as values, with field reads and writes;
- `Vec` as a sequence, with `len`, index, `push`, `pop`, `insert` and `remove`; `.all` and `.any` over integer ranges;
- calls to effect-free functions through their contracts, or, for non-recursive spec functions, through their
  bodies;
- loops with invariants, and termination with `@decreases`.

**What stays a run-time check (hard or unsupported):**

- **Shared mutable state:** shared references, interior mutability and data reached through closures' captures.
  Windjammer's surface helps here: user code has no `&mut` and marks every write at the call with `edit`, so the
  common case is value semantics. Verus and Prusti draw the same benefit from ownership.
- **Floating point.** SMT floating-point theories exist, but they are slow and their results are brittle.
  Float contracts are T0 and T1.
- **Higher-order code.** A closure passed as an argument has no contract of its own in this design.
- **I/O and other effects:** results of effectful calls are unconstrained values to the prover.
- **Non-linear integer arithmetic** (`x * y` with both unknown). The solver sometimes succeeds, and when it does not,
  the result is unknown, never refuted.
- **Loops without an invariant,** beyond what the compiler infers on its own (counter bounds of the P10 shape).

**The fallback rule.** A contract or check that is not proven stays exactly as T0 would check it. The diagnostic gives
the tier and the reason in one line:

```text
note: @ensures at ledger.wj:41 checked at run time (prover: outside the proven subset: float arithmetic)
note: @requires at ledger.wj:12 proven (cached)
error: @ensures at abs.wj:5 refuted: x = 0 gives result = 0, and `result > 0` is false
```

## 4. Performance

A proven fact lets code generation drop a check that would otherwise run every time:

| Check | Today | With a proof |
|---|---|---|
| Index bounds | `v[i as usize]`, checked by Rust | unchecked access in the generated Rust, with the proof id in a comment |
| Integer overflow | checked in every build (`docs/spec/numeric.md:30`) | `wrapping_*`, which gives the same result whenever no overflow occurs, as P10 does |
| `expect` and `?` on a value whose variant is known | a branch to a panic or a return | the value, with no branch |
| `assert` and the contracts themselves | evaluated | removed |
| Division by zero | checked | removed |

**The soundness rule.** A check is removed only when the solver proves that it can never fail. The proof may rest only
on facts that are themselves proven, or checked at run time earlier in the same build: a `@requires` checked at entry,
a `@ensures` of a callee that is either proven or compiled in. No user annotation, cached verdict from another machine,
or timeout ever removes a check. The trusted base is stated plainly: the solver, the VC generator, and the contracts of
standard-library functions written in Rust. Stage 2 tests those contracts against their implementations, and stage 4
replaces them with proofs. Each elision rule ships with mutants, as P10 does: a mutant that removes a check without a
proof must turn a program that must panic into one that does not, and the gate fails if it goes unnoticed.

**Effect on optimization.** The direct saving per check is small, since a predicted branch is cheap. The larger effect
is on what LLVM can do with a loop. A panicking branch inside a loop is a side exit, and side exits block
vectorization of reductions (`s += v[i]`) and of loop bodies that write memory. Rust release builds turn overflow
checks off, so they never pay this. Windjammer keeps overflow checks on, so it does pay it in arithmetic-heavy loops,
and a proof of no overflow is what wins that back. For bounds checks the expected gain is smaller: LLVM already
removes most of them in the kernels measured (`docs/optimization/PASSES.md:170`). The interpreter gains as well,
because the same proven facts let its JIT skip guards the way `bounds_elide.rs` does today, from one fact read by both
engines (section 4a).

**Measurement plan (hypothesis until measured).**

- Programs: `benchmarks/rust_parity/wj/` (sieve, histogram, insertion_sort, matmul, byte_hash, collatz, vec_fill, nbody),
  each annotated with the contracts a careful author would write, and `bench/interp/` for the interpreter.
- Arms: release default, release with proofs and elision, release with `--unchecked-arithmetic` (the upper bound for
  overflow), and the hand-written Rust in `benchmarks/rust_parity/rust/`.
- Metrics: median wall time on a quiet machine, instructions retired, checks remaining in the generated Rust (counted from
  the emitted source), loops LLVM reports as vectorized, and compile time and peak memory for each arm.
- Records: numbers go to `docs/generated/measured.json` from a CI job, with commit and command. None are typed into
  prose.
- Interpreter hypothesis (section 4a): run `scripts/interp_compare.sh` on the `bench/interp/` kernels with and
  without proven facts, and separately with the JIT off (`--no-jit`, `src/interpreter/runner.rs:188`). The prediction is a gain near zero in the closure engine and a
  measurable one with the JIT on. Also record the JIT counters for exits, shadow stores and elisions per kernel. If the
  closure engine gains as much as the JIT, the hypothesis is wrong and section 4a is revised.
- Kill criterion for performance claims: if elision does not beat the release default beyond noise on any program,
  elision still ships (it costs nothing and removes dead checks), but the documentation makes no speed claim.

## 4a. The interpreter and its JIT

Windjammer runs interpreted first, so the interpreter is where contracts meet most programs before anything is
compiled. It plays four roles here: it checks contracts at run time, its JIT drops guards that proofs make dead, it
uses contracts as a parity oracle against compiled code, and it gives agents the fastest loop.

**Checking contracts at run time (T0).** Today the interpreter ignores the contract decorators (section 0). Stage 1
makes both engines check them, with the same messages as the generated Rust: `@requires` on entry, `@ensures` and type
invariants on each return, loop invariants at the head of each iteration. `old(e)` needs a snapshot taken on entry, and
the cost of that snapshot is what decides whether contracts can stay on in interpreted runs. Three rules keep it cheap:

- Snapshot only what the postconditions name. The VC generator already lists the `old(..)` subterms of each `@ensures`;
  the interpreter evaluates exactly those on entry, not the whole argument.
- Snapshot by sharing. A vector is `Value::Vec(Rc<VecBody>)` (`src/interpreter/value.rs:260`) and a struct
  `Value::Struct(Rc<StructVal>)` (`src/interpreter/value.rs:262`); every write goes through `Rc::make_mut`
  (`src/interpreter/builtins/seq.rs:23`). So `old(v)` is a reference-count increment, and the copy happens only if the
  body writes `v` while the snapshot is alive, which is exactly the case where the old value is needed. Prefer narrow
  snapshots such as `old(v.len())` and `old(self.balance)`: a scalar costs nothing to keep.
- Skip what the release policy skips. With `contracts = "requires"`, no `@ensures` runs, so no snapshot is taken.

In machine code, a snapshot of a scalar is one register held to the return, and a snapshot of a vector length is the
same. Snapshots of whole collections keep the unit in the closure engine until measured otherwise.

**Proven facts drop guards in the JIT.** The JIT already removes guards it can prove itself, with local, hand-written
proofs. Each elision rule is a soundness argument written at the top of its file, and each ships with mutants:

- Overflow. An integer `+`, `-` or `*` in machine code is `sadd_overflow` and friends followed by `bail_if`
  (`src/interpreter/resolved/jit/lower_expr.rs:350`, `:355`), which leaves machine code when it fires
  (`src/interpreter/resolved/jit/lower.rs:848`). `ovf_elide.rs` removes that check for one shape only, a `while`
  counter increment under `j < e` (`src/interpreter/resolved/jit/ovf_elide.rs:1`). A proven `@ensures` or loop
  invariant that bounds a value generalizes this to any arithmetic the solver can bound.
- Bounds. `bounds_elide.rs` removes a row access's compare and exit where `j < L` is proved inside a versioned fast copy
  (`src/interpreter/resolved/jit/bounds_elide.rs:1`, with loop versioning in `hoist.rs`). A `@requires(i < v.len())`
  proven at every call site is that fact, supplied by the author instead of rediscovered.
- Option and type speculation. A map lookup in machine code speculates the value's type at entry, and a value of another
  type fails the helper and returns to the closure engine (`src/interpreter/resolved/jit/lower_map.rs:4`). An `expect`
  on a value proven `Some`, or a type fixed by a contract, removes the branch and its exit.

Every guard that goes is also an exit that goes. An exit records every variable in scope (`Exit::spills`,
`src/interpreter/resolved/jit/lower.rs:55`) so the closure engine can resume from that statement
(`src/interpreter/resolved/jit/osr.rs:1`). Inside an inlined step call (`WJ_JIT_INLINE_STEP`,
`src/interpreter/resolved/jit/inline_step.rs:1`) an exit also carries the callee's frame (`CalleeExit`,
`src/interpreter/resolved/jit/lower.rs:76`). Shadow stores keep each callee variable's latest value in the spill
buffer, and every store that reaches an exit has to stay (`src/interpreter/resolved/jit/shadow.rs:1`). Debug builds and
`WJ_JIT_SHADOW_CHECK` verify them at each exit (`src/interpreter/resolved/jit/shadow.rs:19`). The approved resume
ticket for those exits is still to be built (`docs/design/interp-soundness/inline-exit.md`). So fewer exits means fewer
spills kept live, shorter live ranges, smaller resume records, fewer shadow stores that survive the dataflow, and fewer
shadow checks to pass. That matters more to the inlined step loop than the compare itself does.

The JIT reads the same facts as code generation, from the IR (section 7), under the same soundness rule (section 4).
A JIT elision is a memory-safety question, not a wrong number (`src/interpreter/resolved/jit/bounds_elide.rs:8`), so it
takes only proven facts, never T1 results. Each consumer gets mutants in the style the JIT already uses.

**Where the payoff lands (hypothesis).** In the closure engine, a check is a few instructions beside the cost of
dispatching each statement, so removing it should barely register. The resolved engine already does integer arithmetic in
`i64` and falls back only at an edge (`src/interpreter/resolved/fast.rs:1`), so its checks are cheap. In machine code, dispatch
is gone and the guard plus its exit is a large share of a tight loop. The hypothesis is that nearly all of the
interpreter's gain arrives through the JIT. It is a hypothesis until the measurement plan in section 4 records it.

**Contracts as a parity oracle.** Today parity between the interpreter and compiled code is judged on output: the
kernel comparison runs every program on the walker, the resolved engine and the generated Rust, and reports a mismatch
instead of a time (`scripts/interp_compare.sh:15`). With contracts checked by both engines, a divergence usually trips
a contract before it reaches the output, so it arrives as a named violation, such as `deposit: @ensures(self.balance
== old(self.balance) + amount)` with the failing frame's locals (`src/interpreter/failure_locals.rs:1`), at the
function where the engines first disagree. That beats a diff of the last line printed. The parity suites run with
`contracts = "all"`, so this costs nothing in release builds.

**The agent loop.** Two uses follow from the interpreter starting with no compile step:

- Replay counterexamples. When the solver refutes a contract, its model gives concrete arguments. `wj verify` writes
  them as a call, and the interpreter runs it straight away with contracts on. The agent gets a concrete trace (the
  violated clause, the locals, the line) in the same JSON as any run-time error (`wj run --error-format json`,
  ADR-0036), not just a solver model. A replay that does not fail flags a VC generator bug, which is itself worth a
  gate.
- Check now, prove in the background. While the agent edits, it runs the program and its tests interpreted with every
  contract checked, and proofs run in the background on the per-function cache (section 5). A refutation arrives as a
  diagnostic on the next check. The agent never waits on the solver to learn whether its edit runs.

## 5. Compilation cost

Compile time and memory are product features, and weak machines must stay usable.

- **Off by default.** The default level runs no solver. The added cost is parsing and type-checking the contract
  expressions, plus lowering T0 checks.
- **Levels.** A proposed `[verify] level = "off" | "check" | "prove"` in `wj.toml` sets the level for a package, and a
  `[verify.modules]` table overrides it for single modules. `check` is T0 and T1. `prove` adds T2. A library can prove
  its own modules without forcing proofs on its users.
- **Per-function cache.** The key is a hash of the function's IR, the contracts (not the bodies) of everything it
  calls, the type definitions it reads, the encoding version, and the solver's name, version and resource limit. Because
  the prover works one function at a time against callees' contracts, editing a body invalidates only that function.
  Editing a contract invalidates its callers.
- **Deterministic limits.** Each obligation gets a solver resource limit (Z3 `rlimit`, cvc5 `--rlimit`), not a
  wall-clock limit, so the same program gets the same verdict on a fast machine and a slow one. A wall-clock cap exists
  only as a safety net. When it fires, the obligation falls back to T0, and the note says the verdict depended on the
  machine.
- **Timeouts never accept.** A timeout or an unknown result is T0, every time.
- **Parallel and bounded.** Obligations run in a pool capped like the test runner's (`WJ_TEST_JOBS`), with a memory cap
  on each solver process. A machine under memory pressure proves fewer obligations at once. It never proves
  differently.
- **Interpreted runs never wait.** `wj run` interprets with T0 checks. Proving happens in `wj check` and `wj build`, or
  in the background, as `--speculate` does for compiled builds today (ADR-0033).
- **No solver installed** means T0 and T1 for everything, with one note per build saying so.

## 6. Agents

1. **Spec first.** The agent sheet (the pilot packs in `bench/agent-dx/packs/`) gains one step: write `@requires` and
   `@ensures` for each function the task describes, then the body. The contract is the task statement written as code.
   It is shorter than prose and it can be checked.
2. **Counterexamples as inputs.** A refuted contract (T2) or a failing generated case (T1) carries concrete inputs. The
   agent's next step is mechanical: run that input, read the values, fix the body or the contract. The JSON form (below)
   carries the input as Windjammer literals, so it pastes into a test as is.
3. **The model guesses, the solver checks.** When a loop's obligations are unknown for lack of an invariant, the
   diagnostic says so and lists the facts the prover already has. The agent proposes an `@invariant`, and the solver
   either proves it (initiation and preservation) or refutes it with a state that breaks it. A wrong guess costs one
   round trip and can never make a wrong program pass. This is the sound pairing that work combining language models
   with Dafny and Verus relies on.
4. **Contracts as the interface between agents.** One agent writes the signature and the contract, and another writes
   the body. The body is accepted when its contracts are proven, or tested at T1 when proving is off. The handoff is
   the contract, not a paragraph.
5. **Compact context.** An agent working on a caller needs only the callee's signature and contracts. A proposed spec
   view (signatures plus contracts, without bodies, per module, in the agent index) replaces reading whole files.
6. **Review shifts to specs.** A reviewer reads the contract diff and the tier report. Bodies whose contracts are proven
   need less line-by-line reading. Bodies at T0 get the usual review.
7. **Machine-readable diagnostics.** Each contract diagnostic in `wj check --json` (schema v2, extended) carries a
   `contract` object:

```json
{
  "code": "(assigned in stage 1)",
  "severity": "error",
  "message": "@ensures refuted",
  "contract": {
    "kind": "ensures",
    "expr": "result > 0",
    "tier": "proven-refuted",
    "reason": null,
    "counterexample": { "inputs": { "x": "0" }, "result": "0", "violated_at": "abs.wj:5" },
    "solver": { "name": "z3", "rlimit_used": 1200, "cached": false }
  }
}
```

**Pilot.** This ties to the Wj-verify-loop arm of pilot 7 (sheet `bench/agent-dx/packs/pilot7/sheet_v3.md`: one
command, `wj run --verify`). In pilot 7's validation, failures came from hidden edge cases, not from compile errors
(`docs/adr/0037-agent-cost-levers.md:116`), which is the kind of failure contracts are meant to catch.

- Arms: **Wj-verify-loop** (the current sheet) against **Wj-verify-loop with contracts** (the same sheet plus "write
  `@requires`/`@ensures` first; run `wj test`"). After stage 3, add a third arm with proving on.
- Tasks: `bench/agent-dx/tasks_set3/`. Each has an independent oracle with hidden vectors.
- Model: haiku first, the model whose results were valid in pilot 7. Iterate there before spending on larger models.
- Metrics: hidden-vector pass rate, wrong-but-runs count, tokens (input, output, cache), turns, contracts written,
  failures caught by a contract before the oracle saw them.
- Gate to proceed: the contracts arm's pass rate is not lower and its token cost is not higher beyond noise. If
  contracts cost tokens without moving the pass rate, the sheet keeps them optional and the pilot moves to harder tasks.

## 7. Architecture

| Part | Where | Notes |
|---|---|---|
| Parser | the existing decorator path, plus decorators before loop statements | `@decreases` joins the registry (`src/decorator_registry.rs`); `result` and `old` are resolved on the AST |
| Checker | the analyzer | each spec is a `bool`; effect-free via the ADR-0021 facts; write-free via ownership facts; `old` only on `edit` places |
| IR | contract nodes in the semantic layer (ADR-0017) | one lowering, read by the Rust backend, the other backends and the interpreter; the text substitution at `function_wrapping_generation.rs:500` is deleted |
| VC generator | a Windjammer package, `wj-verify`, in the ecosystem, interpreted-first | reads the compiler's IR export, computes weakest preconditions per function, writes SMT-LIB 2 |
| Solver interface | a `Solver` trait in `wj-verify`: `check(query, limits) -> Proven \| Refuted(model) \| Unknown(reason)` | the implementations start a `z3` or `cvc5` process and talk SMT-LIB over stdin and stdout; the process runs under an ADR-0021 `process` grant for that program only |
| Facts | proven obligations published as IR facts, as `src/ir/numeric_facts.rs` does for widths | codegen and the interpreter JIT read facts; neither runs a solver; facts carry the cache key, so stale facts are ignored |
| Cache | the compiler's cache directory, keyed as in section 5 | local only for removing checks (open question 5) |

We own every interface. The solver sits behind our trait, speaks a standard text format and runs as a separate
program, so swapping Z3 for cvc5, or for a solver written in Windjammer later, changes one implementation. No
verifier's code is vendored or copied. The design draws only on published ideas:

- **Dafny**: `requires`, `ensures`, `invariant` and `decreases`, `old`, and modular verification through an
  intermediate verification language (Boogie);
- **Verus**: verifying Rust-like code with SMT, and using ownership to avoid heap reasoning;
- **F\***: refinement types and SMT discharge;
- **Prusti**: contracts on Rust functions, and ownership-based framing;
- **Liquid Haskell**: decidable refinement logic, and inferring refinements instead of asking for them;
- **SPARK**: proving the absence of run-time errors, removing the checks that are proven, and adoption in levels;
- **Why3**: weakest-precondition generation, and several provers behind one interface.

## 8. First customers

- **LedgerKit (financial-management-platform).** Money is integer cents, which is linear arithmetic and in the proven
  subset. Invariants: each transaction's postings sum to zero (`@invariant` on the transaction type), an account's
  balance equals the sum of its postings, and `deposit`/`withdraw` have `old`-based postconditions. A refuted
  postcondition here is a bug in money handling found before any run.
- **windjammerdb.** Storage invariants such as used space never exceeding page capacity, slot offsets inside the page,
  keys ordered within a node, and log sequence numbers only growing. These are bounds and ordering facts, which are in
  the proven subset, and they guard against corruption that tests rarely reach. The exact invariants are confirmed
  against the code in stage 1.
- **std collections.** `insert(i, x)` requires `i <= len`; `remove(i)` requires `i < len`; `binary_search` requires a
  sorted input; `sort` ensures sorted output. These contracts are what let user code prove its own indexing, so they
  come first in stage 3 and are proven in stage 4.

## 9. Rollout ladder

| Stage | Scope | Gate that can fail |
|---|---|---|
| 1. Syntax and run-time checks | IR contract nodes; interpreter and compiled parity; loop and struct positions; `result`/`old` on the AST; spec effect and write checks; removal of function-level `@invariant` with `wj fix`; one run-time module | must-fail fixtures run in both engines with identical reports: `abs` with `@ensures(result > 0)` called with `0`; a loop invariant broken on the third iteration; a type invariant broken by an `edit` method; `@decreases` not decreasing; a spec calling an effectful function (compile error); `old` on a parameter without `edit` (compile error). Must-pass: a parameter named `result_floor` in an `@ensures` compiles |
| 2. Generated tests | contract-driven generators, shrinking, regression-case writing, `@property_test` moved onto them, the fuzz mode | a seeded off-by-one in a contracted `binary_search` that the current `rand::random` generators miss is found and shrunk; std contracts tested against their Rust implementations |
| 3. Proofs and check elision | `wj-verify`, the `Solver` trait with Z3 and cvc5, the cache, levels, JSON counterexamples, elision of bounds, overflow, `expect` and asserts | the `abs` fixture is refuted with `x = 0` in JSON; a wrong loop invariant is refuted; elision mutants (a check removed without a proof) turn a must-panic program into a passing one and fail the gate; with no solver, the build passes at T0; a cache hit runs no solver; default-level build time is unchanged within noise; the section 4 benchmark is recorded |
| 4. Verified std core | std collection and string core proven in Windjammer | every std contract is proven or listed with a reason in a ratchet file that may only shrink |

**Recommendation.** Stages 1 and 2 go in before beta. Stage 1 closes a live divergence between the interpreter and
the compiled build, and a codegen bug, and it settles the one spelling. Stage 2 is cheap and gives agents a concrete
failing input on every contract. Stage 3 is the first major feature after beta. Its prototype (`wj-verify` refuting
the `abs` fixture, with no elision) can start as soon as stage 1's IR nodes land. Stage 4 follows stage 3.

## 10. Open questions

1. **Decorators or keywords?** Recommended: decorators. They exist today, add no keywords, and agents already write them.
   The only grammar change is decorators before loops.
2. **Machine or mathematical integers in specs?** Recommended: the program's own `int` semantics, where an overflow while
   evaluating a spec is a spec failure. One meaning in every tier, and T0 needs no big integers.
3. **Release default?** Recommended: `@requires` checked, plus type invariants at `pub` boundaries (section 3). This is
   the minimum that makes elision sound for callers nobody verified.
4. **Which solver by default?** Recommended: Z3 first, cvc5 second, chosen by measurement on our fixtures once both are
   behind the trait.
5. **Shared proof caches?** Recommended: a verdict from another machine may shorten diagnostics, but it never removes a
   check. Removing checks needs a local proof, until proof certificates (which cvc5 can emit) are checked locally.
6. **Quantifiers beyond integer ranges?** Recommended: not in stage 3. `.all` and `.any` over collections run at T0, and
   over integer ranges they are proven.
7. **Ghost code and lemmas?** Recommended: not in this design. Revisit with stage 3 data on which unknowns are common.
   The fallback to T0 keeps programs correct in the meantime.
8. **Must spec functions be marked `@pure`?** Recommended: no. Purity is inferred from effect and write facts, and `@pure`
   stays an optional declaration that is checked.
9. **Trait method contracts?** Recommended: contracts on a trait method bind every implementation. An implementation
   may weaken `@requires` and strengthen `@ensures`. Stage 1 checks the trait's contracts in every implementation, and
   stage 3 proves the refinement.
10. **Diagnostic codes?** Recommended: allocated from `src/error_codes.rs` in stage 1, one code per contract kind and
    per verdict, with explain pages (ADR-0042).
11. **How does `wj-verify` ship?** Recommended: bundled with `wj` as an interpreted package, so proving needs only an
    external solver, and a missing solver degrades to T0 with a note.
