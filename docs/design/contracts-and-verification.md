---
status: proposal
last_verified: 51953df7c
---
# Contracts and verification: one spelling, four tiers

> **Proposal: not implemented.** This page designs contracts (`@requires`, `@ensures`, `@invariant`, `@decreases`), their run-time, generated-test and compile-time (SMT) tiers, and the check elision that proofs allow. Section 0 states what exists today, with file references; everything else is proposed, and every command, flag, setting, package and diagnostic it names is a plan, not current behavior.

Related: [ADR-0050](../adr/0050-contract-semantics.md) (the language semantics this page relies on, for the owner to
accept separately), [ADR-0002](../adr/0002-local-mutability.md) (explicit `let mut`),
[ADR-0021](../adr/0021-effects-and-capabilities.md) (effects as facts), [ADR-0042](../adr/0042-windjammer-owned-diagnostics.md)
(diagnostics), [optimizer passes](../optimization/PASSES.md) (P10, the first proof-based check removal), the
[interpreter soundness notes](interp-soundness/README.md). This page also cites ADRs that are still **Proposed**:
[ADR-0017](../adr/0017-semantic-ir-for-all-backends.md) (one semantic layer),
[ADR-0030](../adr/0030-interpreter-rejects-what-rustc-rejects.md) (interpreter equals compiled),
[ADR-0036](../adr/0036-runtime-errors.md) (run-time reports), [ADR-0037](../adr/0037-agent-cost-levers.md) (agent cost,
pilots) and [ADR-0039](../adr/0039-stdlib-one-way.md) (one correct way). Nothing here waits for them: the contract nodes
go into the IR that exists today (`src/ir/`), the parity gate is this page's own, and "one way" is the owner's standing
rule whether or not ADR-0039 is accepted.

The owner's questions, answered in one place:

- **How do agents use it?** Write the contract first, then the body. Every failure, at run time, from a generated test
  or from the prover, comes back as a concrete failing input in JSON that replays with one command. The language model
  proposes loop invariants and the solver accepts or refuses them, so a wrong guess never becomes a wrong program. A
  contract that an agent weakens to make its body pass is caught by the spec-integrity gate (section 6.8).
- **Does it help compilation or performance?** Performance, yes: a proven fact removes a run-time check from the
  generated code. Windjammer keeps overflow checks in release builds, so removing them pays off here more than it would
  in Rust, and it is what lets loops with arithmetic vectorize. Compilation gets slower when proving is on, so proving is
  opt-in, cached per function, parallel, and bounded by stated budgets (sections 4 and 5).
- **Compile time or only run time?** Both. Every contract is checked at run time in the interpreter, in tests and in
  debug builds. The decidable part is proven at compile time by an SMT solver, and those checks then disappear.
  Whatever the prover cannot settle stays a run-time check, and the diagnostic names the tier that applied (section 3).

## 0. What is true today

| Fact | Evidence |
|---|---|
| `@requires`, `@ensures` and `@invariant` are compiler decorators, alongside `@pure` and `@uses` | `src/decorator_registry.rs:44`, `src/decorator_registry.rs:48` |
| Decorators parse on items (`docs/windjammer.ebnf:21`, `docs/windjammer.ebnf:67`), on return types (`src/parser/function_parser.rs:32`), on parameters (`src/parser/function_parser.rs:88`) and on fields (`src/parser/struct_parser.rs:73`), but never in front of a statement | `src/parser/statement_parser.rs` has no `Token::Decorator` arm |
| The Rust backend turns `@requires(e)` into a call at function entry, `@ensures(e)` into a check on the captured result, and a function-level `@invariant(e)` into a check after the body | `src/codegen/rust/function_wrapping_generation.rs:373`, `src/codegen/rust/function_wrapping_generation.rs:479` |
| `@ensures` finds `result` by replacing the text `result` in the generated Rust, so a parameter named `result_floor` becomes `__result_floor`, a name that does not exist, and the generated Rust does not compile | `src/codegen/rust/function_wrapping_generation.rs:500` |
| `@ensures` already reads a parameter as its entry snapshot (`__x__for_ensures`), but only where the parameter is a whole space-separated token, never in `p.field`: an implicit `old` with uneven coverage | `src/codegen/rust/function_wrapping_generation.rs:529` |
| The interpreter ignores all three decorators: `@requires(x > 0)` with `abs_pos(0)` prints `0` and exits 0 interpreted, while the generated Rust checks it on entry | no reference to `DecoratorKind::Requires` under `src/interpreter/` |
| Two run-time copies of the checks exist, and the runtime also exports a public `old<T: Clone>` | `crates/windjammer-runtime/src/test.rs:432`, `crates/windjammer-runtime/src/contracts.rs:71`, `crates/windjammer-runtime/src/contracts.rs:140` |
| Codegen emits `@requires`, `@ensures` and `@invariant` in every build, release included | `src/codegen/rust/function_wrapping_generation.rs:373` (no profile test on the path) |
| A shipped example states a false postcondition: `@ensures(result > 0)` on `abs`, which fails for `0` | `examples/decorator_syntax_examples.wj:105` |
| `@property_test` draws inputs with `rand::random`, with no link to any contract and no shrinking | `src/codegen/rust/function_wrapping_generation.rs:229`, `src/codegen/rust/function_wrapping_generation.rs:239` |
| Integer overflow panics in every mode, release builds included; opting out is explicit | `docs/spec/numeric.md:28`, `docs/spec/numeric.md:30`, `src/config.rs:183`, `src/bin/wj_cli_args.rs:42` |
| Narrowing `as` wraps to the low bits; shifts and bitwise operators apply to integers | `docs/spec/numeric.md:166`, `docs/spec/numeric.md:149` |
| An out-of-range index panics | `docs/spec/numeric.md:260` |
| A panic runs no further user code except `defer`red statements of the frames being unwound | `docs/spec/errors.md:90` |
| Release builds already drop an overflow check when a narrow proof covers it (P10, `while i < B` counters), and mutants guard that proof | `docs/optimization/PASSES.md:138`, `src/optimizer/passes/bounded_counter.rs:1` |
| Turning index loops into iterators was rejected with "no benefit measured (LLVM already removes the checks in the kernels)": a design note on a rejected idea, not a measurement record | `docs/optimization/PASSES.md:170` |
| The interpreter's JIT removes row bounds checks it proves cannot fire, and refuses whenever it is unsure | `src/interpreter/resolved/jit/bounds_elide.rs:1`, `src/interpreter/resolved/jit/hoist.rs:1` |
| Effects are inferred per function as facts; `@pure` declares an empty effect set and is checked. The effect pass reads ownership facts and never writes them | `src/ir/effect_facts/mod.rs:1`, `src/ir/effect_facts/analysis.rs:496`, `docs/adr/0021-effects-and-capabilities.md:60`, `docs/adr/0021-effects-and-capabilities.md:74` |
| Parameter ownership is classified as `Owned`, `Borrowed` or `MutBorrowed` | `src/analyzer/mod.rs:293`, `src/analyzer/mod.rs:296` |
| Solver widths are published as facts on the IR for backends to read | `src/ir/numeric_facts.rs:1` |
| `wj run --verify` already exists: interpreted against compiled parity (ADR-0033), debug only, printing `wj verify: OK` | `src/bin/wj_cli_args.rs:177`, `src/bin/wj_cli_args.rs:182` |
| Machine-readable diagnostics exist: `wj check --json` (schema v2) and `wj run --error-format json` (the run-time report, with `stack` and `locals`) | `docs/diagnostics-schema.json`, [ADR-0036](../adr/0036-runtime-errors.md) |

### Known defects in today's contracts

Three bugs in `src/codegen/rust/function_wrapping_generation.rs`, each reproduced with the installed
`wj 0.50.0+691c54ddd` and `wj build --no-cargo` on a three-function file. They are fixed by a **pending fix PR**, not by
this design; stage 0 of the rollout (section 9) is that PR, and its fixtures stay as stage 1 regression cases.

1. **An early `return` skips `@ensures`.** The body is wrapped in `let __result = { .. };` (line 434), and a statement
   that is not last keeps its `return` keyword (line 473), so it leaves the function before the check. For
   `@ensures(result >= 0) fn early(x: int) -> int { if x < 0 { return x } x }`, the generated Rust contains
   `return x;` inside the block, and `early(-3)` returns `-3` with no check. The `?` operator leaves the same way.
2. **A range quantifier in `@requires` is miscompiled.** `@requires((1..v.len()).all(|k| v[k - 1] <= v[k]))` becomes
   `windjammer_runtime::test::requires(true.all(true), "true.all(true)")`.
3. **A borrowed collection parameter named in `@ensures` is snapshotted with `to_string()`.** A `Vec<int>` parameter
   becomes `let __v__for_ensures = v.to_string();` (line 425, the `Borrowed | MutBorrowed` arm), and `Vec` has no
   `to_string`, so the generated Rust does not compile.

So the spelling exists, but its meaning is split. Only one backend checks it, that backend checks it by rewriting
text, and the interpreter does nothing. Stages 0 and 1 fix that before anything new is added.

## 1. Goals and non-goals

**Goals.**

1. **Agent-written code is the primary audience.** A contract is a few tokens that pin down the meaning of a
   function. An agent can write it, read it, check it and hand it to another agent.
2. **Low annotation burden.** Contracts are optional everywhere. A program without them behaves exactly as today. Facts
   the compiler can infer (effects, non-negativity of a counter, `len` bounds after a `push`) are never asked for.
3. **One spelling** (the owner's one-way rule). Each kind of contract has one form, each setting has one key, and the
   forms that exist today keep their names.
4. **The same meaning in every engine.** A contract that fails interpreted fails compiled, with the same report.
5. **Never unsound.** A check is removed only when it is proven, and a proof is used only where every assumption it rests
   on holds in that build (section 4.1). A timeout, a missing solver or an unsupported construct always falls back to
   checking at run time. Nothing in the language says "assume".
6. **Light builds** (see [build speed](build-speed.md)). With proving off, which is the default, the added cost is
   bounded by a measured gate (section 9, stage 1). With proving on, results are cached, run in parallel and bounded by
   numeric budgets (section 5).

**Non-goals.**

- Full functional verification of arbitrary programs. There are no ghost variables, lemmas or proof blocks in this
  design (section 11). Where a proof needs them, the contract stays a run-time check.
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
| Postcondition | function, method | `@ensures(e)` | parameters and `self` (their values at exit), `result`, `old(e)` |
| Loop invariant | `while`, `for`, `loop` | `@invariant(e)` before the loop | everything in scope at the loop head, `old(e)` |
| Type invariant | `struct` | `@invariant(e)` before the struct | `self` and its fields |
| Termination measure | recursive function, loop | `@decreases(e)` or `@decreases(e1, e2, ..)` (lexicographic) | parameters (function), locals (loop) |

Rules:

- **`result`** names the return value inside `@ensures` and nowhere else. It is a contextual name, not a keyword, and it
  is resolved on the syntax tree, never by text substitution.
- **A bare parameter in `@ensures` means its value at exit.** Its value at entry is written `old(x)`. This changes the
  meaning of today's implicit snapshot (section 0); the removal table below has the row and the `wj fix` rewrite.
- **`old(e)`** is the value of `e` at function entry. It is allowed only in `@ensures` and in loop invariants, and `e`
  may mention only parameters and `self`. Two rules keep it to one meaning:
  - **`old` is a deep value snapshot.** `e` must have a structurally owned type (section 3a), the same type rule a
    type invariant reads under. Any other type is a compile error that suggests a narrower snapshot (`old(v.len())`,
    `old(self.balance)`): an atomic, a lock, a `Cell`, an `Rc`, an arena `Handle`
    ([ADR-0025](../adr/0025-arenas.md)), a closure or a type the runtime supplies (declared `@runtime`), at any
    depth. Because a structurally owned type has no interior mutability and no shared ownership, a snapshot by sharing
    (section 4a) has exactly the meaning of a deep copy.
  - **`old` on a value the body cannot change is a lint, not an error.** Which parameters a body changes comes today from
    ownership inference (`OwnershipMode::MutBorrowed`, `src/analyzer/mod.rs:296`) and later from the explicit `edit`
    marker. An inferred fact can flip with an edit to the body, so a build never breaks on it: the lint says
    `old(x)` equals `x` here, and `wj fix` removes the `old`.
- **Spec expressions are effect-free and write-free** (section 3a has the full rule). A spec that breaks it is a compile
  error in every tier, because removing its check in a release build would otherwise change what the program does.
- **Quantifiers are the standard library's sequence methods** over an integer range: `(0..n).all(|i| v[i] >= 0)` and
  `(0..n).any(|i| v[i] == x)`. They run as written at run time. The prover reads `.all` and `.any` over a range as "for
  all" and "there exists". No separate `forall` syntax is added. A closure inside a spec obeys the same effect-free and
  write-free rule as the spec and may only read its captures.
- **Several contracts of the same kind** are joined with "and", in source order. Run-time checks evaluate them in that
  order and report the first one that fails.

**Name clashes with `result` and `old`.** `result` is a common name in user code, so the rules are explicit:

| Situation | Rule |
|---|---|
| A parameter named `result` on a function that has an `@ensures` | compile error; `wj fix` renames the parameter to `result_arg` (or the first free variant) at every use in the body |
| A local `let result = ..` in the body | allowed; specs do not see body locals |
| A closure inside a spec that binds `\|result\|`, or a `let`/pattern in a spec that binds `result` or `old` | compile error; `wj fix` renames the binding |
| A field `self.result` or `p.result` | a field access, unaffected: only a bare name is the built-in |
| A user function or item named `old` or `result` in scope | inside a spec, `old(..)` and `result` always mean the built-ins; a warning names the shadowed item, and a path (`mymod::old(x)`) reaches the user's |
| Outside specs | `result` and `old` are ordinary names with no special meaning |

**Loop decorators.** Statement decorators are new, so their scope is stated:

- The AST gains a `decorators` field on `Statement::While`, `Statement::For` and `Statement::Loop` (constructed today
  in `src/parser/ast/builders.rs:400` and its siblings), and every matcher over those variants is updated. Today no
  statement starts with a decorator token, so the new parser arm takes nothing away.
- Only `@invariant` and `@decreases` are accepted there. Any other decorator before a statement is a compile error.
- Decorators come before the label: `@invariant(lo <= hi) 'outer: while lo < hi { .. }`. A label never sits between
  two decorators.
- The grammar (`docs/windjammer.ebnf`), the formatter and the tree-sitter grammar change in the same stage.

### Removals and changes

| Today | After | Migration |
|---|---|---|
| A function-level `@invariant` (a check after the body) | `@ensures`, which means the same thing | `wj fix` rewrites it; the error names the replacement. `@invariant` keeps two meanings, by position only: on a struct, before a loop |
| A bare parameter name in `@ensures` reads the entry value (`__x__for_ensures`) | a bare name reads the exit value; the entry value is `old(x)` | `wj fix` rewrites a bare parameter that the body can change to `old(x)`; for any other parameter both meanings agree and nothing changes |
| `result` found by text substitution | `result` resolved on the AST | none; a parameter named `result` follows the clash table |
| Two run-time helper sets (`test.rs:432`, `contracts.rs:71`) and a public `contracts::old` (`contracts.rs:140`) | one internal module that user code cannot call | none in user code; the decorators are the only spelling |
| `@ensures`, `@invariant` and `@decreases` compiled into release builds | the release default checks `@requires`, and type invariants only by the `pub` boundary check: the write-path checks of section 4.2 (clause 2) are compiled in at `"all"` and `"proven"` only (sections 3 and 4.2) | a behavior change for release binaries; `[build] contracts = "all"` keeps today's behavior |
| `@property_test` with `rand::random` generators | the contract-driven generator of T1 | `@property_test` keeps its name |
| `examples/decorator_syntax_examples.wj:105`, `@ensures(result > 0)` on `abs` | `@ensures(result >= 0)` | fixed in stage 1, and the false version becomes a must-fail fixture |

### Worked examples

Integer bounds and a result relation:

```wj
@requires(lo <= hi)
@ensures(lo <= result && result <= hi)
fn clamp(x: int, lo: int, hi: int) -> int {
    if x < lo { lo } else if x > hi { hi } else { x }
}
```

A loop with an invariant and a measure. This is the shape the prover handles completely. The early `return mid` is a
return path like any other, and `@ensures` is checked on it:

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

A parameter the body changes, and `old`. The parameter is written with the `edit` marker planned for 0.50.0; until that
lands, the same function is written with today's parameter form, and ownership inference classifies `account` as
`MutBorrowed`. `old` works the same either way:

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

## 2a. Spec and integer semantics

Specs and program code need one stated meaning for every operator, in every tier. This section is that meaning; the
semantic rules in it are also the content of ADR-0050.

### Integers in specs are mathematical

Arithmetic inside a spec is on unbounded integers: `lo + hi` in a spec never overflows, whatever `lo` and `hi` hold. This
follows SPARK's `Assertions => Eliminated` overflow mode, which evaluates assertions in arbitrary precision so specs
never overflow (https://docs.adacore.com/spark2014-docs/html/ug/en/source/overflow_modes.html). It settles the old open
question 2 for three reasons:

- **One meaning in every tier.** Linear integer arithmetic in the solver is on mathematical integers, so T2 needs no
  range encoding for spec terms.
- **No spurious failures.** With machine integers, a correct spec such as `@ensures(result == (lo + hi) / 2)` fails on
  large inputs that the function itself handles, and an agent's cheapest fix is to delete the spec.
- **Values are exact.** A program value enters a spec exactly: a `u64` above `i64::MAX` is that number, not a negative
  one.

T0 keeps this cheap: spec arithmetic runs in checked `i64` and moves to a big integer only when a step overflows, so the
common case costs what program arithmetic costs. The fallback is an implementation detail; the result is always the
mathematical one. Division in specs truncates toward zero and `%` takes the sign of the dividend, as in programs
(`docs/spec/numeric.md:82`). SMT-LIB's `div` and `mod` are Euclidean (the remainder is never negative), so T2 never
emits them bare: `a / b` is encoded as `(ite (>= a 0) (div a b) (- (div (- a) b)))`, which is the truncated quotient
for every sign of `b`, and `a % b` as `a - b * (a / b)` with that quotient. The same two definitions encode program
`/` and `%` (the table below), and a parity fixture checks them against T0 on every sign combination. Widths have no
meaning in specs: `x as i8` inside a spec is the same narrowing as in a program (a function of the value), and its
result is again a mathematical integer.

### Well-definedness is its own obligation

A spec must be defined in every state where it is evaluated: every index in range, every divisor non-zero, every
`expect` on a present value, every shift amount in range, and every `@requires` of a spec function it calls satisfied.
`&&`, `||` and `if` guard their right-hand sides, as in Dafny, so `i < v.len() && v[i] > 0` is well-defined.

- **T0.** A spec that fails while being evaluated stops the program with a contract report whose `verdict` is
  `ill-defined` (section 6.7), naming the spec and the failing subterm. It is never reported as a plain index or
  overflow panic, because the bug is in the contract, not in the function.
- **T2.** Well-definedness is proven before the spec itself. Unknown means T0 for that spec.
- **Termination of spec functions.** A function called from a spec must terminate. A non-recursive function with only
  `for` loops over finite ranges or collections qualifies. A recursive one needs `@decreases`: one measure per strongly
  connected component of the call graph, so mutually recursive functions share a measure, and the measure may be a
  lexicographic tuple. A loop of another shape needs `@decreases`. Otherwise the call is a compile error inside a spec.
  The measure is checked at T0 like any other `@decreases`. At T2 termination is **proven**, not only checked: the
  measure is non-negative and strictly drops at every recursive call and every loop iteration, and a `for` loop over a
  finite range or collection terminates by construction. A spec function whose termination is unknown is used neither
  through its contracts nor by inlining, and the spec that calls it stays at T0. Recursion through a call cycle is
  therefore never assumed under partial correctness inside a spec (section 4.1).
- **Bodies of spec functions keep program semantics.** A function called from a spec is ordinary program code: its
  body has the one meaning of the table below in every tier, with machine integers that panic on overflow, whether it
  is called from a spec or from a program. Only the spec's own terms are mathematical. So the spec
  `@ensures(result == mid(lo, hi))` with `fn mid(lo: int, hi: int) -> int { (lo + hi) / 2 }` means the same thing in
  T0, T1 and T2. Two boundaries make that exact:
  - **Arguments.** A mathematical spec value passed to a spec-function parameter must lie in the parameter type's
    range; `mid(lo + hi, 0)` with `lo + hi` above `i64::MAX` is ill-defined, never wrapped or truncated. The return
    value enters the spec exactly.
  - **Faults inside the body.** Any fault while a spec function runs on behalf of a spec (an overflow, a zero divisor,
    `MIN / -1`, an out-of-range index or shift, a failed `expect`, an unmet `@requires` of a function it calls, or any
    other panic) makes the calling spec ill-defined at that state. It is never a contract violation and never a plain
    panic.

  Each tier reports such a fault the same way, as verdict `ill-defined` with obligation `well_definedness`, naming the
  spec, the spec-function call, and the faulting operation inside the body:
  - **T0** stops with the contract report; its `locals` are those of the faulting frame, and the report adds the chain
    of spec-function calls from the spec to it.
  - **T1** counts a generated input that triggers the fault as a failure, shrinks it, and writes it as a regression
    case.
  - **T2** proves well-definedness before the spec. A spec function that it inlines contributes every obligation of its
    body (overflow, division, bounds, shift, the `@requires` of its callees) as well-definedness obligations of the
    calling spec, under the program encoding of the table below. One that it uses through its contracts contributes
    the obligation that its `@requires` holds, and the proof may then assume its `@ensures` only under **total
    correctness**: three facts of that spec function must be proven in the same build, (1) its `@ensures`, (2) the
    absence of faults in its body under its `@requires` (every overflow, division, bounds, shift and `expect`
    obligation, and the `@requires` of each function it calls), and (3) its termination (below). A refuted obligation
    is a compile error with a counterexample; an unknown one leaves the spec at T0.

  Partial correctness is not enough here, and the reason is specific to specs. A proof of `g`'s `@ensures` alone says
  nothing about a state where `g` faults or never returns: there the `@ensures` holds vacuously. In program code that
  gap is covered at run time, because `g` still runs and its fault stops the program. Inside a spec it is not: once the
  calling spec is proven, its check is removed, and `g` never runs on the spec's behalf again. So the "checked at run
  time" branch of the dependency rule (section 4.1) can never justify an assumption read from inside a spec; only the
  "proven in the same build" branch can. If fact (2) or (3) is unknown, the calling spec stays at T0 (reason
  `spec_function_not_total`), where `g` runs and any fault is reported as `ill-defined`.

  A stronger alternative was considered and rejected: evaluating spec-function bodies mathematically when they are
  called from a spec. That would give one function two meanings, depending on its caller, and a proof about
  `mid` in a spec would say nothing about `mid` in the program.

### Program integers in proofs

Program arithmetic keeps its run-time meaning; the prover models it exactly or not at all.

| Construct | Meaning (unchanged) | T2 encoding |
|---|---|---|
| `+`, `-`, `*`, unary `-` on `int` (`i64`) and the fixed widths | panics on overflow (`docs/spec/numeric.md:28`) | mathematical result plus an overflow obligation per operation |
| `/`, `%` | panic on a zero divisor (`docs/spec/numeric.md:99`) and on `MIN / -1` | two obligations per operation: divisor non-zero, and not `MIN / -1`; the quotient and remainder use the truncating encoding above, never bare SMT-LIB `div` and `mod`. The generated Rust panics on `MIN / -1` even with overflow checks off (https://doc.rust-lang.org/reference/expressions/operator-expr.html#overflow); stage 1 adds a row to the numeric spec so the interpreter is held to it |
| declared `usize` | an exact type ([ADR-0029](../adr/0029-int-at-the-surface.md)) whose width is the target's pointer width | range `0 ..= 2^W - 1` with `W` from the target; the target is part of the fact key (section 5), so a wasm32 proof is never reused on a 64-bit target |
| `x as T` | widening exact; narrowing wraps to the low bits; float to integer truncates and saturates (`docs/spec/numeric.md:166`) | widening: identity. Narrowing: the value modulo `2^N`, read as two's complement. From a float: an unconstrained value in `T`'s range |
| `& \| ^` | bitwise (`docs/spec/numeric.md:149`) | outside linear arithmetic: an unconstrained value in the result type's range. Stage 3b may add a bit-vector encoding when the `byte_hash` kernel shows it is needed |
| `<<`, `>>` | shift; a shift amount at or above the width panics in the generated Rust with overflow checks on | an obligation that the amount is in `0 .. N`, then an unconstrained value in range, as for the bitwise operators |
| `wrapping_*`, `checked_*`, `saturating_*`, `overflowing_*` | exactly as `docs/spec/numeric.md:316` says | exactly: wrapping as `a op b - k * 2^N` with a bounded integer `k`, checked as `None` exactly when the mathematical result is out of range, saturating as a clamp. Elision never rewrites these calls; they keep their own meaning |
| floats | IEEE | unconstrained values; float contracts are T0 and T1 |

## 3. Semantics by tier

Every contract is in exactly one tier for a given build, and the diagnostic and the `--json` output name it. The tier
vocabulary is closed: `checked`, `tested`, `proven`. A separate `verdict` field says what happened (section 6.7).

| Tier | Name | When | What a failure does |
|---|---|---|---|
| T0 | **checked** | interpreter, `wj test`, debug builds, and release builds by policy | the program stops with a contract report (below), exit 101, as for any panic |
| T1 | **tested** | `wj test`, and `wj run --verify` on changed functions | a generated case fails with its shrunk input, written as a regression case |
| T2 | **proven** | `wj check` and release builds at `contracts = "proven"` | proven: no run-time check remains. Refuted: a compile error with a counterexample. Unknown: the contract stays at T0, with the reason |

### The one setting: `[build] contracts`

One key in `wj.toml`, one flag with the same name, and one ladder of four levels. Each level checks everything the level
below it checks:

| Level | Release builds compile in | Prover |
|---|---|---|
| `"off"` | no contract checks | never runs; no proof-based elision except the assumption-free proofs that exist today (P10) |
| `"requires"` (default) | every `@requires`; the `pub` boundary check of type invariants, and no other invariant check (section 4.2) | never runs; as above |
| `"all"` | every contract | never runs; as above |
| `"proven"` | every contract the prover did not prove | runs, cached; proven checks are removed, and proven facts may remove other checks (section 4) |

- **Scope.** The level governs release builds of the package's own code; each dependency's code keeps its own package's
  level, as ADR-0021 attributes grants by package. The interpreter, `wj test`, `wj run --verify` and debug builds check
  every contract whatever the level, because they are the reference for parity. At `"proven"`, `wj check` also runs the
  prover and reports verdicts.
- **Override.** `wj build --release --contracts <level>` and `wj check --contracts <level>` override the key for one
  command. There is no other key or flag for contracts.
- **The word.** "Verify" stays with `wj run --verify` (parity, ADR-0033). This design adds no `verify` command, key or
  package name: the proving level is `"proven"`, the prover package is `wj-prove` (section 7), and a counterexample
  replays through `wj test` (section 6.7).
- **Per-module levels** are deferred (section 12): a library proves its own code by setting its own package level, which
  does not force proofs on its users.

**Why the release default is `"requires"`.** A proof inside a function assumes its `@requires`. At `"proven"`, that
assumption is what lets the compiler remove other checks, so it must hold for every caller, including callers nobody
proved. Checking at entry makes the assumption true. The entry check goes away only for a **closed** function whose
every call site is proven to meet the precondition, in a package at `"proven"`:

- **Closed** is decided on the package's IR: every reference to the function is the callee of a direct, statically
  resolved call. A function is **open**, and keeps its entry check at every level that compiles `@requires`, if any of
  these holds: it is `pub`;
  it is exported (`extern`, FFI, a `main` or test entry point, a process message handler); it is named anywhere other
  than as a direct callee (assigned, passed, returned, stored, captured by a closure, or coerced to a `fn` type or a
  callback); it implements a trait method, since a trait-object or generic call reaches it without a call site naming
  it; it is a default (provided) method of a trait, which every implementing type inherits and which a `dyn` or
  generic call reaches without any implementation naming it; or an attribute or derive registers it with the runtime
  by name (a `@game` system or a decode hook, for example). Call sites of an open function cannot be enumerated, so
  none of them can discharge its entry check.
- **Code loaded after the build makes everything open.** A build or run that can load code after it was built (hot
  reload, [ADR-0024](../adr/0024-hot-reload.md); any later plugin or dynamic-load mechanism) treats every function as
  open, because a swap can add a call site that no proof saw to a callee whose entry check is already gone. The same
  fact, that no entry's ways in are enumerable in such a build, is why it assumes no type invariant at any entry,
  external or internal (section 4.2, clause 3). Refusing such a swap instead was considered and rejected: it would
  make whether a body edit applies depend on proof state, which no one can see from the edit. Today hot reload exists
  only in the interpreter (`wj run --hot`), which checks every contract anyway; its JIT consumes proven facts (section
  4a), and in such a run it receives none that rests on a removed entry check or an assumed invariant. So the rule
  removes no check now, costs that run only those facts, and binds any future compiled hot reload.
- **Generics are decided where they are defined.** A private function `p` of package A called from a generic body in
  A is instantiated in a downstream build B, but B never decides the removal: it is decided on A's generic definition,
  at A's level, in A's build, and carried with A's facts. The proof of the call site on the generic definition holds
  for every instantiation, because the operations of a type parameter are uninterpreted (section 3, T0, generic
  functions), and B cannot add a call site to `p`, which it cannot name. If A's facts are absent, the entry check
  stays.
- **Every call site is proven** means a proven `precondition_at_call` obligation at each direct call in the build. The
  removal is recomputed on every build from the call sites' verdicts and is never cached as a fact of its own, so a new
  unproven caller, or a call site whose verdict becomes unknown, puts the check back.

**This is a behavior change for release binaries.** Today all three decorators are compiled into release builds (section
0). Under the default, a release binary whose `@ensures` would fail runs on where a debug build stops. Parity (ADR-0030,
`wj run --verify`) is defined at the reference level, where every contract is checked: `wj run --verify` compares an
interpreted run with a debug build and already refuses `--release` (`src/bin/wj_cli_args.rs:182`). A release build at a
lower level differs from the reference only on a program that violates its own contracts, which is a bug that the
reference runs report.

### T0: checked at run time

- **Order.** `@requires` is checked on entry, before the body. `@ensures` is checked on every return path: the final
  expression, every `return`, and every `?` that returns early (the `?` case checks against the returned `Err`). The
  `old(e)` snapshots are taken on entry, after `@requires`. A loop invariant is checked before the first evaluation of
  the condition and at the end of every iteration, including one left by `continue`. `@decreases` is checked on every
  iteration and every recursive call: the measure must be non-negative and must strictly drop (lexicographically for a
  tuple). A type invariant is checked after each write and at the `pub` boundary, as the contract of section 4.2
  states (clause 2) and its write-path table derives.
- **Panics.** When the body panics, `@ensures` is not checked: the program is already stopping
  (`docs/spec/errors.md:90`). `defer`red statements still run, and section 4.1 says what a proof may assume inside them.
- **Blame.** A failed `@requires` points at the caller's call site, because the caller broke the contract. Every other
  contract points at the function that broke it.
- **The report** follows ADR-0036: the contract kind, the expression as written, the values of the names it mentions
  (the `locals` of the JSON report), the tier and the verdict. The interpreter and the compiled build print the same
  report. Stage 1 gates this as a parity case.
- **Generic functions.** A spec on a generic function may use only operations its bounds provide. At T0 it runs as
  written. At T2 the operations of a type parameter are uninterpreted: the prover assumes nothing about `<` on `T: Ord`
  beyond its being a function, so an obligation that needs the order laws is unknown and stays at T0. Order laws for
  user `Ord` implementations wait for proven trait contracts (open question 9).
- **`async` functions and processes.** On an `async` function, `@requires` and the `old` snapshots are taken when the
  call is made and `@ensures` is checked when the task completes, on its result. A message handler in the process model
  ([ADR-0019](../adr/0019-process-model.md), Proposed) is a function, with the same rules. A panic in a process ends
  that process and its state, so no proof outlives it (section 4.1, condition e).
- **Hot reload** ([ADR-0024](../adr/0024-hot-reload.md)). A swap that changes a function's contracts applies the new
  contracts to calls that start after the swap. A swap that changes a type invariant is refused like a change to the
  type's layout, and falls back to a restart (`docs/adr/0024-hot-reload.md:33`). Every swap invalidates the JIT facts of
  the functions it changes, because a fact's key includes the function's IR hash (section 5), and a run that can swap
  treats every function as open, so no entry check is ever removed in it (the closed-function rule above) and no type
  invariant is assumed at any entry in it (section 4.2, clause 3).

### T1: generated tests

`wj test` builds a generator for each function that has contracts:

- **Inputs satisfy `@requires` by construction, not by filtering.** Filtering random inputs starves on tight
  preconditions such as the sorted input of `binary_search`. The generator builds inputs for the recognized shapes:
  sorted (generate, then sort), bounded (draw inside the bound), length relations, and non-empty. When a solver is
  installed, it seeds boundary inputs that satisfy the precondition: smallest, largest, equal endpoints, empty and
  one-element collections, and values next to every literal in the contract. Random filtered inputs fill the rest.
- **Give-up rule.** When fewer than the requested number of valid inputs (default 100) appear within ten times as many
  attempts, the run reports "could not generate inputs for `f`" with the precondition named, and counts it as a
  failure to test, never as a pass.
- **No `@requires`.** A `@property_test` or a contracted function with no precondition is driven by a type-directed
  generator: boundary values of each parameter type (`MIN`, `MAX`, `0`, `1`, `-1`, empty, one element), then seeded random
  values. The seed is printed and the run is reproducible.
- **The oracle is `@ensures`** together with every T0 check inside the call.
- **Shrinking.** A failure is reduced to a minimal input and written as an ordinary test case next to the function's
  tests, so it stays as a regression case.
- **Mutation score.** `wj test` mutates the body of each contracted function (a flipped comparison, an off-by-one, a
  dropped statement) and reports a contract that kills no mutant as vacuous (section 6.8).
- **Inside `wj run --verify`.** The parity command agents already run (ADR-0037 L5) also runs T1 on the contracted
  functions changed since the last run, within a fixed budget (default 2 s of wall clock and 200 cases per function).
  On a failure it prints the shrunk input as a Windjammer call and stops before the compiled build.
- `@property_test` keeps its name. Its random generators (`src/codegen/rust/function_wrapping_generation.rs:239`) are
  replaced by these generators, so there remains one way to say "test this property".
- Coverage-guided fuzzing of user programs is not part of T1. It is a stage of its own after beta (section 9).

### T2: proven at compile time

The prover verifies each function on its own: the body against its own contracts, with each call replaced by the
callee's contracts. A function proves `@requires` at each call it makes, and assumes `@ensures` after the call
returns, under the dependency rule of section 4.1. Editing a body therefore re-proves that function, and its callers
only when the edit changes something their fact key records: the body of a spec function they inlined, the
callee's inferred write set or effect set, or the verdict of a fact their proof assumed, such as a spec function's
absence of faults or its termination (sections 2a and 5).

**What it proves (the decidable or well-supported subset):**

- linear integer arithmetic with the encoding of section 2a, including the overflow and division obligations;
- index bounds (`0 <= i < len`), `len` arithmetic, ranges, slices;
- `Option` and `Result` as algebraic data types: `expect`, `?`, `??` and `match` exhaustiveness on values whose
  variant is known;
- structs and enums as values, with field reads and writes;
- `Vec` as a sequence, with `len`, index, `push`, `pop`, `insert` and `remove`; `.all` and `.any` over integer ranges;
- calls to effect-free functions through their contracts, or, for non-recursive spec functions, through their bodies;
- loops with invariants, and termination with `@decreases`.

**What stays a run-time check (hard or unsupported):**

- **Shared mutable state,** as section 3a defines it.
- **Floating point.** SMT floating-point theories exist, but they are slow and their results are brittle.
- **Higher-order code.** A closure passed as an argument has no contract of its own in this design.
- **I/O and other effects:** results of effectful calls are unconstrained values to the prover.
- **Non-linear integer arithmetic** (`x * y` with both unknown), bitwise operators and shifts beyond their range
  obligations. The solver sometimes succeeds; when it does not, the result is unknown, never refuted.
- **Loops without an invariant,** beyond what the compiler infers on its own (counter bounds of the P10 shape).

**The fallback rule.** A contract or check that is not proven stays exactly as T0 would check it. The diagnostic gives
the tier and the reason in one line:

```text
note: @ensures at ledger.wj:41 checked at run time (prover: outside the proven subset: float arithmetic)
note: @requires at ledger.wj:12 proven (cached)
error: @ensures at abs.wj:5 refuted: x = 0 gives result = 0, and `result > 0` is false
```

## 3a. Framing and aliasing

A proof about a call has to know what the call may change. Effect facts do not say that: ADR-0021's `effects(fn)` is
the set of capabilities a function uses (fs, net, clock, randomness; `docs/adr/0021-effects-and-capabilities.md:60`),
and the effect pass reads ownership facts without writing them (`docs/adr/0021-effects-and-capabilities.md:74`). So
"effect-free" does not imply "write-free", and this section is the rule the prover and the spec checker use.

**The write set of a call.** A call may change exactly:

1. each argument whose parameter the callee may change (`MutBorrowed` today, `edit` once that marker lands), and
   everything reachable from it **by ownership**: its fields, the elements of its collections, recursively;
2. nothing reachable through a value inside that argument whose type is not structurally owned (below: an `Rc`, a
   `Cell`, an atomic, a lock, an arena `Handle`, a type the runtime supplies); such data is shared mutable state, and
   the prover does not frame it;
3. no static, no global, and no value captured by a closure, unless the function touches shared mutable state.

The callee's own body is checked against this set: a write outside it is visible in the IR as a store, and the checker
refuses a function whose contracts are used at T2 when its stores escape the set. Because each parameter is either
read-only or changed as a whole owned value, two arguments never alias in a way the prover must consider, provided no
call passes overlapping places with at least one writable (`f(edit a, edit a)`, or `g(edit a.x, a)`). Today that is
enforced only by rustc's borrow checker on the generated Rust (E0499 and E0502), which runs after the prover and not
at all on interpreted runs. So `wj-prove` does not rely on it: until the `edit` marker lands with its own Windjammer
diagnostic that refuses such a call, the VC generator treats a call whose writable argument may overlap another
argument as outside the subset (reason `outside_subset`), and the call's obligations stay at T0. Without overlap, a
read-only argument passed next to a changed one sees the value before the call.

**Structurally owned types.** A type is structurally owned when every value reachable from a value of it is owned
by that value, so it can change only through a write on its access path (section 4.2). The set is defined positively
and is closed: a type is in it only by one of these rules, and every other type is out, whether or not any rule names
it.

- the scalars (`int` and the sized integers, `float`, `bool`, `char`) and `string`;
- the std owned collections (`Vec`, `HashMap`, `HashSet`, `BTreeMap`, `VecDeque`) whose element, key and value types
  are structurally owned; they qualify by this rule, not through the fields that implement them;
- `Option`, `Result` and `Box` of structurally owned types, and tuples and fixed-size arrays of them;
- a struct or enum declared in Windjammer, not as an `extern` type ([ADR-0012](../adr/0012-rust-interop-boundary.md)),
  whose declaration does not carry the runtime fact (below) and whose fields are all structurally owned;
- a type parameter `T` under the bound `T: StructurallyOwned` (generic code, below).

**Recursive types are judged coinductively** (the greatest fixpoint): while a type's own cycle is checked, the type is
assumed to qualify, and it qualifies if every other field on the cycle does. So `enum List { Cons(int, Box<List>), Nil }`
qualifies, and `enum Shared { Cons(int, Rc<Shared>), Nil }` does not, because `Rc` is out. The least fixpoint would
refuse every recursive type, the list included, though a list owns every value reachable from it.

So interior mutability (`Cell`, `RefCell`, `AtomicI64` and every other atomic, `Mutex`, `RwLock`, `OnceCell`,
`OnceLock`), shared ownership (`Rc`, `Arc`, `Weak`, the `std::sync` shared handles), an arena `Handle`, a closure, a
`dyn` trait object, an `extern` type and every type the runtime supplies are out.

**Runtime-supplied is a declared fact, not a shape.** Our std declares runtime types and functions with stand-ins that
the backend replaces, and neither a missing body nor a stand-in field tells them apart from Windjammer code:
`AtomicI64` has the field `_opaque: int` and bodiless methods (`std/sync/atomic.wj:5-7`, `:20-35`), but `struct Rng {}`
has stand-in bodies such as `fn float(self) -> float { 0.0 }` (`std/random.wj:84-101`), and so do `TcpStream {}`
(`std/net/mod.wj:246`), `ProcessHandle { id: i32 }` (`std/process/mod.wj:19`), `Connection {}` (`std/db.wj:5`) and the
free functions of `std/sync.wj`, whose bodies are `Err("... maps to windjammer_runtime::sync::...")`
(`std/sync.wj:26-38`). So stage 1 makes it a declaration: a new decorator,
`@runtime(native = "<name>", rust = "<path>")`, registered in `src/decorator_registry.rs` (the one table of decorators
the compiler gives a meaning), on the std declaration of every type and free function the runtime implements. The two
bindings are two strings, so the decorator carries both: `native` is the name the interpreter registers the value
under (`native!(RngObj, "Rng")`, `src/interpreter/builtins/std_sys.rs:174-175`; `AtomicI64` through `atomic_ctor!`,
`src/interpreter/builtins/sync.rs:160`), and `rust` is the path the backend prints
(`std::sync::atomic::AtomicI64`, or a `windjammer_runtime::...` path). The decorator is the single source of truth; the name lists that decide related
facts today (`src/type_classification.rs:432-478`, which names `TcpStream` and every atomic) become readers of it. The
fact means:

- a type that carries it is out of the set, whatever its fields or method bodies say, and every method of it is
  runtime-supplied;
- a function or method that carries it, directly or through its type, is opaque to the spec checker: its effect set and
  write set come from its declaration (`@pure`, `@effect`), never from a stand-in body, and with neither it counts as
  touching shared mutable state, so no spec may call it. `Rng::float` advances runtime state through a plain receiver,
  as `AtomicI64::fetch_add` does (`std/sync/atomic.wj:27`), and `@invariant(self.r.float() < 0.9) struct S { r: Rng }`
  is refused on both counts: the read of a runtime type, and the call of an opaque function. Neither depends on the
  effect pass, which gives the `random`, `sync` and `time` modules no effect today (`src/ir/effects.rs:72-81`, a
  tracker item of its own);
- a type whose documented meaning is shared carries the fact before its runtime backend lands. `ConcurrentMap<K, V>`
  (`std/map.wj:162-165`, "thread-safe map ... stub until dashmap/papaya backend") is a Windjammer stub over a `HashMap`
  today and carries `@runtime(native = "...", rust = "...", stub = "HashMap stand-in")` now, so the backend change cannot move it
  out of the set or into it;
- the arena types are runtime types (`crates/windjammer-runtime/src/arena.rs:24`, `:62`) and carry the fact on their
  std declaration (stage 1 adds the `std::arena` declarations ADR-0025 describes; std has none today). That is the rule
  that excludes a `Handle`, though its representation is an index: its referent changes through the arena, on no
  access path of the handle;
- a runtime type with value semantics and no interior mutability (`Duration`) may say so with
  `@runtime(native = "...", rust = "...", owned)`, which admits it to the set. That flag is part of the trusted base (section 4.4),
  tested against the implementation like the std contracts.

Stage 1 keeps the fact honest with a set-equality gate, not a list, with one side per engine, apart from a declared
`stub`:

- **Interpreter side:** the `native` names of the `@runtime` declarations equal the native type names of the built
  registry. The gate reads the `Registry` value the interpreter constructs, not its source text, so a registration made
  through a macro (`atomic_ctor!`, `src/interpreter/builtins/sync.rs:160`) counts the same as `native!` or `r.native`.
- **Rust side:** every `rust` path resolves (a generated probe crate names each one, and rustc must accept it), and every
  `pub` type and `pub fn` of `crates/windjammer-runtime/src` is named by a fact, by a std function row, or is marked
  internal next to the item (`#[doc(hidden)]`), so an exclusion lives with the helper and not in a list.
  `tests/std_functions_surface_test.rs` scans only the top-level `pub fn`s of each module today (its header,
  `:1-4`); stage 1 adds the scan of `pub struct`, `pub enum` and `pub type` items.

A runtime type declared without the fact, or a fact whose binding does not resolve and is not a `stub`, fails the
build. A type added to the runtime later is out the day its binding is added, because the gate refuses its
declaration until it carries the fact.

**Generic code: an inferred bound that callers meet.** A type parameter is structurally owned only under the bound
`T: StructurallyOwned`. It is inferred the way Rust infers an auto trait: a generic type gets it when its invariant, a
spec or an `old` reads a value of type `T` (`Wrapper<T>`, whose invariant reads its `T` field), and a generic function
gets it when its body constructs, names or passes on an instantiation that needs it (`fn wrap<U>(u: U) -> Wrapper<U>`
gets `U: StructurallyOwned`). Bounds propagate through calls to a fixpoint, and each instantiation site (below) checks
them against the type arguments the instantiation typer computes for it. So `wrap(AtomicI64::new(0))` is a compile
error at that call that names the chain (`U` of `wrap`, then `T` of `Wrapper`, then the read in `Wrapper`'s
invariant), though `Wrapper<AtomicI64>` is never written, and `wrap(5)` compiles. The bound is shown in `wj outline`
and in the contract schema, and is written only on a bodiless trait method (below). An inferred bound added to a `pub`
function is a breaking change that the contract diff reports (section 6.8). The Rust backend prints nothing for it.

**Where the type arguments come from: the instantiation typer, stage 1T.** The bound is only as strong as the types it
is checked against, and the front end cannot compute them at this head:

- The analyzer recognizes a type parameter by the shape of its name, one uppercase letter or a letter and a digit
  (`is_generic_type_param`, `src/analyzer/generic_analysis.rs:14-31`). It never computes the type arguments of a
  generic call; rustc does, after code generation.
- The declaration side exists. The bound inference of `src/inference.rs` infers `Clone`, `Display` and operator bounds
  from bodies and prints them for rustc to check at the call sites (`:1-16`). It reads type parameters from the
  declaration's generic list (`:223`), and it skips any function with a `where` clause (`:218-220`), which this bound
  may not do.
- The only substitution of type arguments in the front end is the numeric solver's
  (`src/ir/constraint_gen/structure.rs:749`), which tracks integer widths, not user types.

So the bound needs a new pass, and this design makes it a prerequisite phase of stage 1 with its own gate (section 9)
rather than assume it. Stage 1T adds the instantiation typer to the type owner, `src/typing`, which holds only the core
surface today (`src/typing/mod.rs:1-2`). Its contract:

- **Inputs.** Declared types only: parameter, field and return types, `let` annotations, struct literals, turbofish
  arguments and the std signatures of `std/rust_core.wji`. A binding's type is its annotation or the type of its
  initializer, computed forward. Type parameters come from the declaration's generic list, never from the shape of a
  name.
- **Sites.** Every place a generic item is instantiated is a site, not only a direct call:
  - a call, a path call (`Wrapper::new(x)`) and a struct literal of a generic type;
  - a method call that resolves to a generic impl: for `impl<T> Box2<T> { fn wrap_it(self) -> Wrapper<T> }`, the
    impl's parameters are read from the receiver's type, so `wrap_it()` on a `Box2<AtomicI64>` is refused at the call;
  - a generic function named as a value (`let f = wrap;`, `xs.map(wrap)`, a field initialized with `wrap`), which is
    instantiated where it is named. Its type arguments there are variables that the uses of the value in the same
    body fix, the one place the typer reasons backward: `let f = wrap; f(AtomicI64::new(0))` is refused at
    `let f = wrap`, with the call as the note, and `let f = wrap; f(5)` compiles. A variable that no use fixes is
    unknown;
  - a coercion to `dyn Trait` and the selection of an impl (trait impls, below).

  A generic item named in another generic body with one of that body's parameters passes the bound on to that
  parameter, as a call does.
- **Fail closed.** At each site the typer answers met, not met or unknown, and only met admits the program. Unknown is
  refused with a diagnostic that names the site, the type parameter and the expression whose type it could not
  determine, and asks for an annotation. The typer does not reproduce rustc's backward inference, so in
  `let x = Default::default(); takes_atomic(&x); let w = wrap(x);`, where only the call of
  `fn takes_atomic(a: &AtomicI64)` fixes the type of `x`, the argument of `wrap` is unknown and the program is refused,
  not admitted. The cost is an annotation, only at sites that instantiate a bound-carrying parameter.
- **Trait impls: an inferred bound may not hide behind a trait (Rust's E0276 rule).** A call through
  `dyn Store<AtomicI64>`, or through `X::put` under `X: Store<AtomicI64>`, names the trait method and not the impl, so
  a bound inferred only on the impl would never be checked. One rule per kind of parameter closes this:
  - a bound inferred on a type parameter of the impl method itself, or on a trait parameter that the method's
    signature names, must be declared by the trait method. An impl whose inferred bound the trait method does not
    declare is refused at the impl, with a note that points at the trait declaration. A trait method with a default
    body gets the bound inferred from that body. A bodiless trait method is the one declaration with no body to infer
    from, and the one place the bound is written (`fn put<U: StructurallyOwned>(self, u: U)`), so every use of the
    trait sees it: `dyn Store<AtomicI64>` is then an ill-formed type, refused wherever it is written or inferred;
  - a bound inferred on a type parameter of the impl alone (`impl<T> Store for Box2<T>`, a trait with no `T`) is
    lifted onto the impl as a `where` clause, Rust's rule for an impl's own parameters, and checked at every site that
    selects the impl: a coercion of a `Box2<A>` to `dyn Store` (an unsizing, which the typer treats as a site), a
    bound `X: Store` met by `X = Box2<A>`, and a method call that resolves to the impl. A coercion whose source type
    is unknown is refused.
- **Output.** The type arguments of every site, keyed by AST node identity like the compiler's other published facts,
  read by the bound check and by `wj outline`.

**Both engines run the check before anything executes.** The compiled engine runs the typer and the bound check in
`wj check` and `wj build`, before code generation. The interpreter does not run the analyzer up front today: it runs it
lazily, once per module, and only for programs that reassign certain parameters or evaluate an unsuffixed integer
literal (`src/interpreter/compiled_facts.rs:11`, `:17-18`), and it swallows every failure (`:262-272`, `catch_unwind`
and `.ok()?`). Rule 9 does not use that path. For every program with a module that declares a contract or uses a type
that has one, the interpreter runs eagerly at load, before the first statement: the typer and the bound check, the
rest of rule 9 and the invariant-read rule (section 4.2), and the published duplication table (section 4.2). A refusal
is a compile error with the same text as `wj check`, and the run does not start. A panic or an internal failure in any
of them is an internal error that stops the run, never a fallback. A hot swap runs the same checks on the new module
set before it swaps, and a refusal keeps the old code. The load-time cost is a line of the stage 1 build-cost gate
(section 9).

- **Why a bound, not a check of every monomorphized instantiation.** Both engines must refuse the same programs with
  the same diagnostic, and the interpreter does not monomorphize: it runs `wrap` once with whatever value arrives. A
  check of instantiations would exist only in the compiled engine, which reaches them through rustc's
  monomorphization, or would become a run-time check in the interpreter that fires at the first call instead of at
  compile time. The bound is decided by the instantiation typer and the bound check over declarations and
  instantiation sites, which both engines run before anything executes (above), so both refuse
  `wrap(AtomicI64::new(0))` from the same pass with the same text.
- It is also modular: a library's generic function is checked once, its callers read the bound from its signature, and
  no downstream instantiation can reopen it, which an instantiation check could not promise for a generic body
  instantiated in another package.

**Shared mutable state.** A type counts as shared mutable state when it is not structurally owned, except a closure
whose captures are all structurally owned, which the prover frames through its captures. A function that reads or
writes a static, a global, or a value of such a type is in this class. Its contracts are checked at T0 and
T1. At T2 its obligations are unknown, its callers learn nothing from its `@ensures` about the shared data, and every
value reachable through a shared handle is unconstrained after any call.

**Specs are write-free.** A spec expression, and every function it calls, must have an empty effect set (the ADR-0021
facts, the same check `@pure` gets today) and an empty write set by the rule above: no store to any variable, field,
element, static or shared cell. Spec functions are found by inference, so `@pure` is optional.

## 4. Performance

A proven fact lets code generation drop a check that would otherwise run every time:

| Check | Today | With a proof (stages 3a to 3b) | Later (stage 5, after measurement) |
|---|---|---|---|
| Index bounds | `v[i as usize]`, checked by Rust | one hoisted check before the loop (`hi <= v.len()`), after which LLVM drops the per-iteration checks; never `get_unchecked` | `core::hint::assert_unchecked` or unchecked access, only if the benchmark shows the hoisted form leaves a cost |
| Integer overflow | checked in every build (`docs/spec/numeric.md:30`) | `wrapping_*`, which gives the same result whenever no overflow occurs, as P10 does; or a versioned loop (section 4.3) | as above |
| `expect` and `?` on a value whose variant is known | a branch to a panic or a return | the value, with no branch | |
| `assert` and the contracts themselves | evaluated | removed | |
| Division by zero and `MIN / -1` | checked | removed | |

Every elision form before stage 5 stays memory-safe if the proof is wrong: a wrong overflow proof gives a wrong number,
never undefined behavior, and a wrong bounds proof still meets a real check. This bounds the damage a bug in the trusted
base (section 4.4) can do.

### 4.1 The soundness rule

A check is removed only when the solver proves that it can never fail, and the proof may be used only where its
assumptions hold in the build that uses it.

**The dependency rule.** Every proof records its assumption set: the caller's `@requires`, each callee `@ensures` it
used, each type invariant and each loop invariant. A fact derived from the proof is valid in a build only if every
assumption in its set is either

- **proven in the same build,** its own fact valid by this same rule (recursion through a call cycle is sound for
  partial correctness, by induction on call depth, in program code; an assumption read from inside a spec needs total
  correctness, section 2a), or
- **checked at run time in that build,** which never applies to an assumption read from inside a spec (a spec
  function's `@ensures`, absence of faults or termination), because removing the spec's check also removes the run
  that would have checked it; otherwise, under all five of these conditions:
  - (a) the check dominates the use: it runs on every path to it (an `@ensures` check on every return path, which is
    what known defect 1 breaks today);
  - (b) the build's policy keeps the check compiled in;
  - (c) T0 evaluates the same expression the SMT encoding assumes: both are lowered from one IR contract node, with the
    semantics of section 2a, and a parity fixture runs every contract in both;
  - (d) no write through an alias can happen between the check and the use: section 3a rules this out for
    framed data, and data reached through a shared handle is never assumed;
  - (e) a panic cannot be recovered in a way that keeps using the state: a panic stops the program
    (`docs/spec/errors.md:90`) or, in the process model, the process and its state; the one place user code runs after
    a panic is a `defer` body, so **a proof inside a `defer` body assumes no fact established in the enclosing body**.

**What each level allows.** The ladder of section 3 makes the rule easy to meet:

- At `"proven"`, every contract the prover did not prove is compiled in, so every assumption is proven or checked, and
  conditions (a) to (e) are what remain to hold.
- At `"off"`, `"requires"` and `"all"`, the prover does not run, and **no solver-based elision happens**. Only the
  assumption-free proofs that exist today (P10) apply. In particular, `"off"` drops `@requires`, so no proof that
  assumes one could be used, and none is.
- A callee in another package counts as checked only if that package's level compiles its `@ensures` in; otherwise the
  assumption must be proven locally in this build.
- No user annotation, cached verdict from another machine, wall-clock timeout or debug-build verdict ever removes a check.
  The fact key (section 5) carries the level and every assumption's justification, so a fact proven under one policy
  is never reused under another.

### 4.2 Type invariants: one contract

A type invariant is a property of values, not of calls. This section states it once, as three clauses, and every table
below is derived from them: each row names the clause it comes from, and a row that cannot be derived from the clauses
is a defect in the row, not an extension of the rule. Clause 1 is the result the clause 2 checks produce, not something
enforced on its own, so a row may never cite clause 1 to drop a check that clause 2 requires. Function bodies are not
in the IR yet: `IrNodeKind` has four variants, and `AstPassthrough` stands for every expression, because "codegen still
reads the AST directly" (`src/ir/node.rs:446-465`). So this section does not rest on IR expression nodes. It says, for
each engine, what makes its checks reach every path: the type's own impls for the compiled engine, and one published
table of sites for the interpreter ("Both engines, one source", below).

**Every duplicate is a `clone`.** A value of an invariant type can be produced from an existing one only through the
type's `clone`, so the `clone` row below is the one chokepoint for duplication. The rule that makes this true:

- A type with `@invariant` is never `Copy`. The implicit `Copy` of SPEC-TRT-005 (`docs/spec/traits.md:107`: "Types
  whose fields are all `Copy` are `Copy` without a derive") does not apply to it, and `@derive(Copy)` on it is a
  compile error whose `wj fix` drops `Copy` from the derive. The same holds for any type that holds an invariant type
  by ownership at any depth. Windjammer reports it, not rustc, so the interpreter refuses the program too.
- **In the compiled engine, Rust's type system is the chokepoint.** A value of a type that is not `Copy` can be
  duplicated in Rust only by calling its `Clone` impl, and for an invariant type that impl is the checked one the
  backend generates. So every `.clone()` the backend prints, whichever part of the backend prints it, runs the check,
  and so does every clone that Rust code makes on its own: a generic `T: Clone` body, `Vec::clone`, `vec![x; n]`,
  `Rc::make_mut`. No IR node and no list of print sites is needed, and a clone printed by code added to the backend
  later is checked the day it is added. A derived `Default` is covered the same way, because its check is in the impl.
- **In the interpreter, the published duplication table is the chokepoint.** Values there are "immutable trees behind
  `Rc` with copy-on-write" (`src/interpreter/MODULE.md:33`), so evaluating an expression never duplicates a value on
  its own: passing or storing a value shares it. A `clone` written in the source runs the type's checked `clone`, as in
  the compiled engine. An inferred duplicate runs it exactly at the sites the compiler publishes, which are the sites
  where the Rust backend prints a clone (below).
- **In the interpreter, duplicates inside std operations go through one routine.** A std operation can duplicate an
  element that no source `clone` and no table site names. In compiled code Rust calls the element's checked `Clone`
  impl inside each. In the interpreter each is a builtin that copies the `Value` and runs nothing. At this head,
  grepping `src/interpreter` for builtins whose Rust counterpart clones an element finds:
  - on a list: `[self; 2]` (a `vec!` repeat, `src/parser/primary_expression_parser.rs:356-368`, copied at
    `src/interpreter/intrinsics.rs:58-66`), `to_vec` (`src/interpreter/builtins/seq.rs:228`), `concat` (`:266-280`,
    `[Vec<T>]::concat` needs `T: Clone`), `repeat` (`:335-343`), `resize` and `fill` (`:404-416`) and
    `extend_from_slice` (`:423-428`);
  - on an iterator: `iter::repeat` (`src/interpreter/builtins/iter.rs:45`, `src/interpreter/iter.rs:324`), the
    `cloned` and `copied` adapters (`src/interpreter/builtins/iter.rs:61`), `clone`, which clones the buffered items
    and clones a collection or range by value (`:64-68`), and `cycle`, whose buffer replays the items (`:121-123`,
    `src/interpreter/iter.rs:301-320`);
  - on an `Option` or a `Result`: `cloned` and `copied` (`src/interpreter/builtins/option.rs:287`, `:412`);
  - on any value: `clone`, `to_owned` (`:454-455`) and a second `to_vec` registration (`:464-466`);
  - on a native container: the `OrderedMap` and `OrderedSet` `clone`, which clones the entries
    (`src/interpreter/builtins/std_ordered.rs:128-131`), and the `clone` of a `Cell` or `RefCell`, which clones the
    contents (`src/interpreter/builtins/shared.rs:270-274`);
  - `Rc::make_mut` and `Arc::make_mut` on a shared handle, which clone the contents (`src/interpreter/builtins/shared.rs:87-102`);
  - the enumerable family (`std/enumerable.wji`) on a collection: the Rust runtime implements it for a collection
    through `WjCollExt<T: Clone>`, which clones every element (`crates/windjammer-runtime/src/enumerable.rs:152`,
    `:251-258`), so `xs.sorted()`, `xs.group_by(f)` and the rest duplicate each element. On any receiver, `unique`
    clones each element into its seen set and `intersperse` clones its separator (`:51-56`, `:98-101`). The
    interpreter's versions share the values (`src/interpreter/builtins/enumerable.rs:108-192`).

  Stage 1 adds one routine, `Interpreter::duplicate(value, site)`, which runs the type's checked `clone` on a value
  whose type is, or holds by ownership, an invariant type, and shares the value otherwise. Every builtin that
  duplicates an element calls it once per copy, and a failure is reported at the statement that called the builtin,
  which is where the compiled engine's panic points. The list above is what a reading of the code finds today; it is
  not what closes the set. The set is closed by declaration, and the declaration is held by two gates, one per
  direction:
  - **Every element-bearing builtin has a row.** A registry test walks the built `Registry` (not the source text) and
    takes every registration whose receiver kind can hold a user value, which an exhaustive match over `Kind`
    (`src/interpreter/builtins/mod.rs:52-77`) in the test decides, so a new kind is classified before the test
    compiles: today `Vec` (with `VecDeque`), `Tuple`, `Map`, `Set`, `Entry`, `Iter`, `Option`, `Result`, `Rc`,
    `Cell`, `Struct`, `Enum`, `Any` and every native type, plus each path function of those types
    (`r.func("Rc::make_mut", ..)`). Each must have a std declaration, a row in `std/rust_core.wji`, a row of the
    enumerable family in `std/enumerable.wji` or a declaration of a runtime type in another `std/` module (the arena's
    `alloc` and `get`), or be one of two named intrinsics, the `vec!` repeat and `iter::repeat`. There is no other
    exception and no allowlist. Stage 1 adds the missing rows. A spelling that ADR-0039 keeps off the portable surface
    gets a Rust-only `@internal` row, the form `capacity` and `extend_from_slice` already have
    (`std/rust_core.wji:39-40`, `:53-54`): today that means `resize`, `fill`, list `repeat`, `to_vec` and `concat`
    (`:16-17` records their removal), iterator `cycle` and `clone`, `clone`, `to_owned` and `to_vec` on any value,
    the ordered-container `clone`, the `Cell` and `RefCell` `clone`, and `Rc::make_mut` with `Arc::make_mut`. A
    registration that no row can describe, such as an interpreter-only alias, is deleted (one way).
  - **Each row's `@dup` agrees with rustc.** A row carries `@dup` exactly when its Rust counterpart needs `Clone` of an
    element, and that is checked, not read off the builtin. The core surface gate already compiles one Rust call per
    row with the element instantiated as `i64` (`tests/core_surface_rustc_test.rs:12-14`). Stage 1 compiles each row a
    second time with the element instantiated as a probe type that implements every trait a row can require except
    `Clone` and `Copy`: a row whose probe call fails on an unmet `Clone` bound must carry `@dup`, and a row whose probe
    call compiles must not. The enumerable rows are probed through the runtime method the surface table names
    (`src/stdlib_surface/enumerable.rs:1-6`), once with a collection receiver and once with an iterator receiver,
    which gives the family `@dup(receiver = "collection")` and `unique` and `intersperse` a plain `@dup`.

  The `@dup` fact is read by the lowering table (`src/stdlib_surface/lowering.rs`), beside the rows the Go emitter
  already prints through `wjClone` (`std/rust_core.wji:32`, `:332`, `:336`). The builtin registry accepts a `@dup`
  row's builtin only as a `duplicating` entry, which is handed the routine and has no other way to copy an element,
  and the registry test requires the `@dup` rows plus the two intrinsics to equal the `duplicating` registrations. So
  an element-copying builtin added without a row turns the registry test red, a row without its `@dup` turns the
  rustc probe red, and the duplication audit below observes what both engines do.
- The one duplicate that is not a `clone` is the `old(e)` snapshot, a spec value that the program never reads (Terms).

**Both engines, one source: the published duplication table.** Where an inferred duplicate happens is decided once,
by the compiler's ownership inference, and both engines read that one decision:

- **The table.** For each function, the compiler publishes the sites where a value of an invariant type is duplicated
  or where a receiver `self` is moved out, keyed by AST node identity as `src/ir/clone_facts.rs` already keys its
  sites ("Data only, keyed by AST node identity", `src/ir/clone_facts.rs:10`). Every producer of an inferred clone
  writes its sites into it (the classification below), and the Rust backend prints a clone of a value of an invariant
  type only from it.
- **The interpreter reads it** from the same analyzer run, in-process with no cargo, eagerly at load for every program
  with a module that declares or uses an invariant type, before the first statement (Generic code, above). It does not
  use the lazy, per-module path of `src/interpreter/compiled_facts.rs`, which computes facts only for some programs
  (`:11`) and swallows a failure (`:262-272`): a failure to publish the table stops the run as an internal error. The
  inferred receiver mode of each method of such a type, which decides whether `log.push(self)` is a clone or a move,
  is read from the emitted signature, as that file already does for parameter passing
  (`src/interpreter/compiled_facts.rs:3-9`). "Reported at the inferred clone" is then the same statement in both
  engines.
- **The backend prints duplicates of invariant values in one place.** Stage 1 routes every site in `src/codegen/rust`
  that prints a duplicate, in any spelling, through one helper. For an expression whose type is, or holds by ownership,
  an invariant type, the helper looks the site up in the table, and a site that is not there is an internal compiler
  error, in every build of the compiler.
- **The duplication audit: a gate over what the emitted program does, not over the backend's text.** A text match
  cannot hold the helper rule. The backend prints duplicates in many spellings (`.clone()`, `.cloned()`, `.copied()`,
  `.to_vec()`, `.to_owned()`, `clone_from`, a `vec![x; n]` repeat, `.repeat(n)`, `resize`, `extend_from_slice`,
  `Clone::clone`) from dozens of files under `src/codegen/rust`, and Rust's own code duplicates inside `Vec::clone`
  and every generic `T: Clone` body. So the gate reads the program's behavior. Under a test-only compiler flag, the
  checked `Clone` impl the backend generates for an invariant type records an event before it returns, and the helper
  wraps every duplicate it prints in a scope that names its table key, so a clone that Rust code makes inside that
  call (`to_vec` cloning each element) is attributed to the key. The interpreter's `duplicate` routine and its source
  `clone` record the same events with the same keys. The gate runs the stage 1 fixtures, `examples/` and the
  conformance programs that use invariant types, in both engines, and fails on:
  - an event in the compiled run with no enclosing key: a duplicate that the table does not list, printed by any file
    in any spelling, reported with the Rust backtrace that made it;
  - any difference between the two engines' sequences of (key, statement, type) events: a duplicate that one engine
    checks and the other does not, such as a builtin missing its `@dup` row.

  It covers every spelling and every file, including ones added later, because it observes the duplicates and does
  not enumerate print sites. Its corpus is derived, not chosen: one generated program per `@dup` row and per named
  intrinsic of the closed set above, each duplicating a value of an invariant type through that row, plus the stage 1
  fixtures and the programs named above. A row added later gets its program from the same generator. The event key
  scope opens after the receiver and arguments are evaluated and wraps only the duplicating call, so a duplicate made
  while evaluating an argument keeps its own key. Stage 3b's mutants show it red (section 9).
- **Why this, under "one way".** The decision has one producer (the ownership inference) and one carrier (the table),
  and both engines consume the carrier, which is the pattern the interpreter already uses for parameter passing and
  integer widths. It is also the data an expression-level IR node will carry: when the expression IR of
  [ADR-0017](../adr/0017-semantic-ir-for-all-backends.md) lowers bodies, the key changes from an AST node to an IR
  node and the table becomes an attribute of the duplicate nodes, with no second mechanism and no change to any rule
  here.
- **Rejected: expression-level IR (ADR-0017) as a stage 1 prerequisite.** ADR-0017 is Proposed
  (`docs/adr/0017-semantic-ir-for-all-backends.md:7`) and has no schedule. Making it a prerequisite would hold the
  pre-beta stage 1 on a rewrite of every backend, and it would not remove the need for the one-helper rule, since
  lowering bodies does not by itself stop a backend from printing a clone the IR does not have. Until it landed, the
  interpreter would still need a source for the duplicate sites, which would be a second, interim way. The IR is a
  prerequisite of one later thing only: the stage 3b coverage fixture below, and with it any T2 assumption of a type
  invariant.

**Code the backend adds.** Every construction or duplicate the Rust backend introduces that the source does not
spell is classified here, from its producer. A producer not in this table may not emit a clone or a construction of an
invariant type; the one-helper rule and its gate enforce that for clones.

| Producer | What it emits | Class |
|---|---|---|
| `src/ir/clone_facts.rs` (CLONE-BORROWED-TO-OWNED) | a clone of a field or element of a borrowed parameter consumed as an owned value | a duplicate: the `clone` row; a table site |
| `src/auto_clone.rs` (reuse clones) | a clone of a value moved and used again (`log.push(self)` followed by a later use of `self`) | a duplicate: the `clone` row; a table site |
| `src/codegen/rust/move_at_last_use.rs` (MOVE-LAST-USE) | no clone: at the last use of a binding, from the liveness facts | a move: no check, except a receiver `self` moved out, which is the move row and a table site |
| The `.clone()` fallbacks printed as text in `src/codegen/rust` (for example `src/codegen/rust/statement_generation.rs:1057-1060`) | a clone where the backend cannot move | a duplicate: the `clone` row; printed only through the helper, so a table site |
| The `std::mem::take` rewrite (`src/codegen/rust/statement_generation.rs:1031-1056`, and the call-argument writeback at `:1098-1119`) | `Default::default()` in place of a field moved out, a construction the source does not have when the field is written back | refused for invariant types: `type_supports_mem_take` (`src/codegen/rust/statement_generation.rs:1145`) is false for a type whose `Default` constructs a value of an invariant type. Where the source itself resets the field (`let v = x.f; x.f = Buf::default()`), the backend prints `std::mem::replace(&mut x.f, <the source's reset>)`, which runs the source's own construction once, so both engines check that one construction at the reset. Where the field is written back, the backend clones it (a table site), and the clone passes, because a field is not mid-update in a method of the type that holds it |

Rejected for the `mem::take` rewrite: treating a construction the backend introduces as not a write. The check of a
derived `Default` lives in the impl, so exempting backend code would need a second, unchecked constructor next to the
checked one, and any code that reached it would build an unchecked value.

Rejected: keeping `Copy` and checking at every copy site. A copy of a small type happens at every by-value pass, return
and `let`, so the check would sit on each of them, almost all outside any update, and every copy form would need its
own IR node and its own row. A copy form added later without a row would reopen the gap silently, which is the
per-row patching this section exists to end. A `clone` of a small type costs a bitwise copy plus the same shallow
check, and it runs only where a value is really duplicated.

**Terms.**

- **The type's own methods** are the methods of every `impl` block for the type in the package that defines it. A
  closure written inside one of them is not one of them: its body is a function of its own, so a write in it to a
  captured `self` is checked at once (the store and call rows), and a closure that outlives the method can never write
  to a `self` that the exit check has already passed.
- **A write** creates a value or changes one in place: a constructor (a struct literal, a derived `Default`, a decode,
  an `extern` or FFI return, a `clone`), a store to a place (`p.used = n`, `p.used += 1`), or a call that
  receives a place as writable (an `edit` or `MutBorrowed` argument, the receiver of a method that changes it, or the
  element of a `for edit` loop, whose write ends at the end of each iteration). An `old(e)` snapshot (section 2) is not
  a write: it is a spec value, taken on entry and read only by `@ensures` and loop invariants, never by the program, so
  no check runs on it: T0 takes it with an unchecked copy, not with the type's checked `clone`. Without this,
  `old(self)` in a method entered on a mid-update `self` would fail at the snapshot.
- **A method changes its receiver** when its write set (section 3a) includes `self`, through its own writes or through
  a call on `self` to a method that does.
- **The access path** of a write is the chain of values from the root of the written place down to the place itself:
  for `self.inner.items.push(x)` it is `self`, `self.inner`, `self.inner.items`; for `accounts[i].balance = 0` it is
  `accounts`, `accounts[i]`, `accounts[i].balance`; for a constructor it is the new value.
- **An entry** is the way a call reaches a function's body. A method has two: the **internal entry**, used only by a
  call on `self` from inside the type's own methods, and the **external entry**, used by every other call. Any other
  function has only an external entry.
- **The ways into an entry** are its call sites, plus every way section 3 lists by which code reaches a function
  without a call site naming it. They are **enumerable** when the build sees all of them: in a static build, the ways
  into the external entry of a closed function (section 3) and into the internal entry of every method, whose callers
  are all inside the type's own methods; in a build that can load code after it was built, none.

**The contract.**

1. **Where it holds.** A type invariant holds for every value of the type outside the bodies of the type's own methods.
   It is not a precondition, so no function gets an entry check for it except the `pub` boundary check below.
2. **Checked after every write.** After a write, every value on its access path whose type has an invariant is checked,
   innermost first, except `self` inside its own type's methods while it is the method's receiver, which is checked on
   exit from the external entry that is running, or where the method moves it out, whichever comes first.
3. **Assumed only where every way in is covered.** A proof assumes an invariant at an entry only if every way into that
   entry is enumerable in this build and each is checked at run time or carries a proven obligation, or a check at the
   entry itself (the `pub` boundary check) covers them all. In a build that can load code after it was built, nothing is
   enumerable, so the first condition holds at no entry. Such a build also assumes nothing at a checked entry, by
   choice and not by derivation, since the boundary check does not need enumerability: it keeps every run-time check
   and drops every assumption, so its soundness never depends on which swaps happen. Below `"proven"` no prover runs,
   and nothing is assumed either.

**The write paths, derived from clause 2.**

| Write path | Check | From |
|---|---|---|
| Struct literal; derived `Default` (every all-default struct gets one, `@game` included; `docs/spec/attributes.md:10`); `extern` and FFI returns | the new value, once it is complete: after the literal, when `default()` returns, after the return | clause 2: a constructor's access path is the new value |
| Every decode into the type: typed JSON ([ADR-0027](../adr/0027-typed-json-derive.md)) and every other `Deserialize` format (`docs/spec/attributes.md:34`), a save-game load or a network read included | after decode; a violation is a decode error, not a panic. A round trip of a mid-update `self` through bytes is therefore checked where it comes back in | clause 2, as a constructor |
| A `Copy`, implicit or derived | none needed: refused at compile time, because a type with an invariant is never `Copy` (above). A bitwise copy runs no code, so there is nowhere to put the check | clause 2, as a constructor, closed by refusal |
| Every `clone`: `self.clone()`, `Clone::clone(x)`, a generic `T::clone`, a clone the ownership inference inserts (a move out of a borrow, as in `keep(self)` with a borrowed receiver and `fn keep(s: Span)`), inside the type's methods or anywhere else | the new value, after the clone. The check is emitted once, in the type's clone itself, so every call form and every caller reaches it: a derived `Clone` checks the copy before it returns, and a written `clone` builds its result with a struct literal, which the row above already checks. It is shallow, and a clone already costs the size of the value, so it adds no new order of cost. An `old(e)` snapshot is not a clone in this sense (Terms) | clause 2, as a constructor |
| A store: `p.used = n`, `p.used += 1`, `self.inner.x = 5`, `accounts[i].balance = 0` | after the statement, each value on the path whose type has an invariant, innermost first: `p`; `self.inner` and not `self`, inside `self`'s own methods; `accounts[i]`, then `accounts` if its type has one | clause 2 |
| A call with a writable place argument: `inc(edit p.used)`, `inc(edit self.inner.n)`, a `MutBorrowed` borrow of `p.used` or `v[i]`, a mutating method on a field (`p.items.push(x)`, `self.inner.items.push(x)`), `helper(edit p)`, `helper(edit self)` | at the call site, after the call returns, each value on the argument's path whose type has an invariant, innermost first, with the same exception for `self`. The callee's parameter type (`int` in `inc`) carries no invariant, so the check is the caller's | clause 2 |
| A `for edit a in accounts` loop | at the end of each iteration, the element's path (`accounts[i]`, then `accounts` if its type has one) | clause 2: each iteration's write ends there |
| A call to a method of the type from outside the type (`p.add(x)`): every call except a call on `self` inside the type's own methods | for a method that changes its receiver (Terms): on exit from the method's external entry, on every return path, for the receiver. A method that cannot change its receiver, such as a getter, does no write to it and has no exit check; a value above the receiver on its path (`accounts` in `accounts[i].add(x)`) is checked at the call site, by the row above | clause 2: the call row's check of the receiver, emitted once in the external entry, which only such calls use |
| A call on `self` inside the type's own methods (`self.recount()`) | none at the call or in the callee; the external entry that is running checks `self` on exit | clause 2's exception (Eiffel's rule, below) |
| A move of `self` out of a method of its type, where the receiver is owned: into a `let`, a field, a collection (`log.push(self)`), a closure, or a by-value argument of any call other than a call on `self` | `self`, at the move, as the exit check would have checked it. A move into a call on `self` (`self.finish()`, or `Self::finish(self)`, the same call written another way) is a call on `self` and checks nothing; returning `self` is a return path, checked by the exit check of an external entry | clause 2's exception ends there: a moved-out `self` is no longer the receiver, and no exit check could reach it |
| A write inside a function to its own parameter (`fn helper(edit b: Bag)` writing `b.count`) | at that write, by the store and call rows | clause 2: `b` is not `self` inside a method of `Bag` |
| Hot reload ([ADR-0024](../adr/0024-hot-reload.md)) | not a write: a swap that changes the invariant is refused like a change to the type's layout (section 3) | clause 1: the invariant is part of the type |

**An invariant reads only structurally owned data: a type rule.** An `@invariant` expression, and every spec
function it calls, reads only values reachable from `self` by ownership, and every value it reads has a structurally
owned type (section 3a). Any other read is a compile error that names the read and its type: a static or a global, and
a value of any type outside the set, whether interior mutability (`Cell`, `RefCell`, an atomic, `Mutex`, `RwLock`,
`OnceCell`, `OnceLock`), shared ownership (`Rc`, `Arc`, `Weak`), an arena `Handle`, a closure, a `dyn` object, an
`extern` type or a type the runtime supplies (declared `@runtime`, section 3a). A read of a type parameter gives it the
inferred `StructurallyOwned` bound, checked at each call (section 3a). The check is on types, so the analyzer enforces
it, and a type the rule does not name is refused, not missed. The reason is aliasing. A write through another handle to such data (a second
`Rc`, a `Cell::set` through a shared reference, another arena user) is on no access path of `self`, and so is an
atomic changed through a plain receiver: `AtomicI64::fetch_add` takes `self` without writing it
(`std/sync/atomic.wj:27`), so `@invariant(self.n.load(Ordering::SeqCst) <= 10) struct C { n: AtomicI64 }` would be
broken by a method that calls `self.n.fetch_add(100, ...)`, whose write set does not include `self`, with no check
anywhere. Clause 2 could never check such a write, so the invariant may not read the data. A type may still hold a
field that is not structurally owned, provided its invariant does not read it. A value of an invariant type behind a
guard (a `Span` in a `RefCell` or a `Mutex`) keeps its own invariant: a write through the guard has the guarded value
on its access path and is checked like any store.

**Paths that need no row**, from the sweep for duplication and aliasing:

- **Destructuring** (`let Span { lo, hi } = s`, a `match` that binds fields) yields the fields, not a value of the
  invariant type; a field of an invariant type was checked at its own writes. Rebuilding a value is a struct literal.
- **Struct update syntax** (`Span { lo: 1, ..s }`) does not exist (`docs/spec/grammar.ebnf:241`); if it is added, it is
  a struct literal, and the literal row covers it.
- **Moves of any value other than a receiver `self`** carry a value that was checked at its last write, because
  outside its own type's methods no value is ever mid-update; a move is not a duplicate.
- **Encoding** a value (serialization, `Debug`, a send over a channel by move) only reads it; the bytes become a value
  again only through a decode, which is checked.
- **`Rc::clone`** copies a handle, not the value; writes through either handle are stores, and the rule above keeps
  shared data out of every invariant.
- **Foreign code.** An `extern` return is a constructor, an argument the declaration marks writable is a call with a
  writable place, and a function that foreign code calls back is open (section 3). A write by foreign code through an
  argument it received read-only is undefined behavior in the generated Rust, so it is a defect of the `extern`
  declaration, which is in the trusted base (section 4.4), not a language path.
- **`unsafe` blocks** (`"unsafe" block` is a primary expression, `docs/spec/grammar.ebnf:217`). The statements inside
  are ordinary statements, and every row applies to them. What only an `unsafe` block can do in the generated Rust
  (call an `unsafe` foreign function, write through a raw pointer it got from one) is foreign code: the foreign-code
  rows cover the calls, and a write that reaches a value of an invariant type off every access path is a defect of the
  block, in the trusted base (section 4.4) beside the `extern` declarations. At `"proven"`, a function that contains an
  `unsafe` block is outside the subset (reason `outside_subset`), so no proof assumes anything about what it does.

**The entries, derived from clause 3.** At `"off"`, `"requires"` and `"all"` no entry assumes anything. At
`"proven"`:

| Entry | Static build | Build that can load code |
|---|---|---|
| External entry of a `pub` function | assumed: the `pub` boundary check, compiled in at `"proven"`, covers every way in | nothing assumed |
| External entry of any other open function (section 3) | nothing assumed: its ways in are not enumerable and no check at the entry covers them | nothing assumed |
| External entry of a closed function | assumed only if every call site carries a proven obligation that the argument satisfies the invariant, discharged from the clause 2 checks that dominate the call | nothing assumed |
| Internal entry of a method | assumed only if every call on `self` that uses it carries such a proven obligation, because no such call is checked at run time | nothing assumed |

The proof records an assumption in its assumption set (section 4.1), per obligation, from the solver's unsat core.
Whether it holds is recomputed on every build from the call sites' verdicts, as for entry-check removal, and never
cached as a fact of its own; an obligation whose proof used an unjustified invariant assumption is not used, and its
check stays. A value reachable by ownership below a parameter (an element of a `Vec<Account>`) is not covered by the
shallow boundary check, so at an open function it is assumed to satisfy nothing beyond its type. A value returned by a
function of another package is assumed only if that package's level compiles its write-path checks, as for a callee's
`@ensures` in section 4.1.

**The levels** choose which of the clause 2 checks a release build compiles in; clause 3 then says what may be assumed:

| Where | Invariant checks compiled in |
|---|---|
| Interpreter, `wj test`, debug builds, `wj run --verify` (T0, the reference) | every write-path check above, and the `pub` boundary check |
| `"off"` | none |
| `"requires"` (the release default) | the `pub` boundary check only, and nothing is assumed, because no prover runs |
| `"all"` | as the reference |
| `"proven"` | as the reference, minus the checks the prover proved |

**The `pub` boundary check** runs at the entry of each `pub` function, for each parameter whose own type has an
invariant, `self` included. It is part of the external entry, so a call on `self` from inside the type's own methods,
which uses the internal entry, never runs it. It is how a value from code this package does not control is checked
once, where it comes in.

**Cost: checks are shallow.** A check evaluates the invariant expression of each value on the write's access path,
innermost first, and the boundary check evaluates it for the parameter itself. Neither walks the values reachable by
ownership: after `accounts[i].balance = 0`, only `accounts[i]` (and `accounts`' own type, if it has an invariant) is
checked, not the other elements, and a `pub` function that takes a `Vec<Account>` checks no element at entry, because
`Vec` has no invariant. Each element was checked at its own write paths. So a write costs the length of its access path
times the cost of the invariant expressions on it, in debug builds and the interpreter alike, never O(n) in the size of
a collection. An invariant that itself quantifies over a collection costs what it says at each check, as any
contract does.

**Calls on `self` (Eiffel's rule)** are clause 2's exception seen from the call site. A call on `self` from inside the
type's own methods neither checks nor assumes the invariant of `self`: no check at its entry or exit, and the caller
learns nothing about it when the call returns. This is the rule of Eiffel, where only qualified calls check the class
invariant (Meyer, *Object-Oriented Software Construction*, 2nd ed., chapter 11, "Class invariants"). Values below
`self` are not exempt: `self.inner` is not `self`, so a write through it checks `Inner`'s invariant at once. At T2 the
exit obligation belongs to the external entry, so a private helper method that is only ever called on `self` has no
exit obligation, and one that returns in the middle of an update is correct. So the ordinary pattern needs nothing
special:

```wj
@invariant(self.count == self.items.len())
struct Bag { items: Vec<int>, count: int }

impl Bag {
    pub fn add(self, x: int) {
        self.items.push(x)   // self is mid-update: count is one behind
        self.recount()       // a call on self: no check at entry or exit
    }                        // the external entry of `add` checks the invariant here
    fn recount(self) { self.count = self.items.len() }
}
```

Clause 3 also settles a hot swap of this code. If `add` is swapped to call `self.recount()` at a new point, the swap
invalidates the facts of `add` only, but no fact of `recount` assumed the invariant at its internal entry in the first
place, because a run that can swap enumerates no entry's ways in.

**Fit with the `edit` decision.** Under the owner's `edit` decision, receivers stay unmarked, so `self.recount()` above
is written exactly as shown; Eiffel's rule needs no marker on `self`, because it keys on the receiver being `self`
inside the type's own methods, not on a mode. Field-passing helpers become an option rather than a requirement, and
they follow the call-site marker like any other place: `inc(edit p.used)` checks `p` after the call (the call row
above), and `fix_counts(edit self.used, self.capacity)` passes two disjoint fields of `self`, so the overlap refusal of
section 3a, which matches the owner's `f(edit a, edit a)` decision, does not apply. Passing `self` to a function that
is not a method of the type, as in `helper(edit self)`, is a call from outside the type: inside `helper` its parameter
is not `self` of a `Bag` method, so each write there is checked (the parameter row), and at the call site `self` is
left to the exit check of the running external entry. Visibility changes what such a call reports. Passing a
mid-update `self` to a `pub` function fails at T0 at once, because that function's boundary check guards a way in for
values from code this package does not control, and it cannot tell a caller in the same package from any other. Passing
it to a private function reports nothing until that function writes to it or duplicates it, because clause 1 is not a
precondition: a read-only call is not a write, so clause 2 checks nothing there. A duplicate taken in there is a
`clone`, and a `clone` is a constructor, so `fn dup(b: Bag) -> Bag { b.clone() }` called as
`self.snapshots.push(dup(self))` mid-update fails at the clone (the `clone` row), before a broken `Bag` can be stored.
The same holds for a small type: `Span { lo: int, hi: int }` with `@invariant(self.lo <= self.hi)` is not `Copy`. In
a method of `Span`, `self.lo = 10; log.push(self); self.lo = 0` uses `self` after the push, so the push is a duplicate
whatever receiver mode the inference picks: an inferred clone, which fails there. Where the push is the method's last
use of `self`, it is an inferred clone if the receiver is borrowed and a move of `self` out of the method if it is
owned; either way it fails at the push, and both engines take the mode from the same emitted signature. These examples
write no `*self`: the parser accepts a prefix `*`, but the normative grammar leaves it out on purpose
(`docs/spec/grammar.md:7`; `unary_expr` at `docs/spec/grammar.ebnf:202` has only `-` and `!`), and the contract rules
do not need it.

Closures are stricter than straight-line code, and that is deliberate. A closure is not one of the type's methods
(Terms), so the exception for `self` does not reach its body, and each write it makes to a captured `self` is checked
at once. In a method `add_all(self, xs: Vec<int>)` of `@invariant(self.total == self.items.sum()) struct Tally`,
`xs.iter().for_each(|x| { self.items.push(x); self.total += x })` fails at the push, because `total` is one item
behind there, though the next statement restores the invariant; the same body written as
`for x in xs { self.items.push(x); self.total += x }` is checked only on exit from the method. The rule is sound either way, because a closure can outlive the method and
write after the exit check has passed, and the diagnostic for a write in a closure names this rule and suggests the
loop.

**Coverage test.** Stage 3b carries a registry fixture over every cell of (write-path row above) x (external entry,
internal entry) x (static build, build that can load code). Each cell states its check, from clause 2, and its
assumption, from clause 3, and runs a program that breaks the invariant by that write path inside a function reached
by that entry in that kind of build: T0 must report it, and T2 may use an invariant assumption only where the cell
allows one. The expected check of each cell is not read from the row's text. It is computed from clause 2: the fixture
takes the IR write node the cell's program produces, computes its access path, and expects a check of every value on
that path whose type has an invariant, minus `self` inside its own type's methods. That is the derivation rule, and the
row is compared against it, not the other way round. The fixture fails for a cell with no stated check or assumption,
for a row whose stated check is weaker than the computed one, and for a cell whose program disagrees with its
classification.

The fixture does not start from the rows' list of node kinds, because a duplication form missing from that list is
exactly the gap it must find. It walks every IR node kind with an exhaustive match that has no wildcard arm, so a node
kind added to the IR does not compile into the fixture until it is classified. That match is not vacuous while bodies
are still AST, because an opaque node has a fixed classification: an `AstPassthrough`, or any later node that stands
for an expression the IR has not lowered, fails the fixture whenever its result type is an invariant type, holds one
by ownership, or is unknown. An opaque node says nothing about whether it writes, duplicates or moves, so no row can be
derived for it. The fixture is therefore red until the expression IR of ADR-0017 lowers every expression that
produces such a value, and T2 assumes no type invariant until then (below). Run-time checks do not wait for it: they
rest on the type's own impls and the published duplication table (above), which the stage 1 fixtures cover in both
engines. Each kind is one of: a write, with its
row; a duplicate, which produces a value from an existing one without moving it (a copy, an explicit or inferred
`clone`, a move out of a borrow, a decode of bytes taken from a value, and any later form), with its row; a move of a
receiver `self`, with its row; the `old(e)` snapshot, whose result the fixture checks is read only by spec expressions;
or a kind that cannot produce a value of an invariant type, which the fixture checks on the node's result type. A node
that produces a value of an invariant type and has no row fails the fixture, whatever its kind. Deleting any one
classification turns it red, and so does a weakened row: a `clone` row that checks only `self.clone()` passes a
`dup(self)` program that agrees with it, and the computed check still fails it. So does an invariant type made `Copy`
again (the refusal deleted): the IR then holds a copy node producing a `Span` from `self`, the `Copy` row states no
check because it relies on the refusal, and the computed check of the new value fails it. So does the opaque mutant,
which classifies `AstPassthrough` as a kind that cannot produce a value of an invariant type: that classification's
result-type check fails on the first passthrough whose result is a `Span`, such as the `log.push(self)` of the
duplicate cell. Until it passes, T2 does not assume type
invariants at all, whatever the level.

### 4.3 Overflow checks: coalescing without a change of meaning

Rust's overflow checks cost 3.5% geomean and up to 10.7% at worst, and more than half of that is blocked optimization,
vectorization above all ("An Integer Overflow Endgame", USENIX Security 2026,
https://mktrm.github.io/files/int_overflow_usenix26.pdf). Windjammer keeps the checks on, so it pays this. Two ways to
win it back keep the meaning "the program panics at the operation that overflows", exactly:

- **Loop versioning** (stage 3a). Before a loop, one range test computed from the loop's bounds decides whether any
  operation in it can overflow. If not, a fast copy with wrapping arithmetic runs; otherwise the checked copy runs. No
  wrapped value is ever produced, so the panic, its line and its `locals` are those of the checked program. This is
  HotSpot's loop predication in source form
  (https://developers.redhat.com/articles/2022/03/16/range-check-elimination-loops-openjdks-hotspot-jvm).
- **Late checks in the JIT** (stage 3a). In a region with no effects (the ADR-0021 facts) that is restartable from a
  snapshot of its inputs, the JIT may check overflow once at the end. On a detected overflow it restarts the region on
  the checked path, which panics at the exact operation with the exact locals. The observable meaning, and ADR-0030
  parity, do not change.

### 4.4 The trusted base

A check is removed on the word of these components. Each one is listed with what limits the damage of a bug in it:

| Component | Mitigation |
|---|---|
| The SMT solver (Z3, cvc5) | pinned versions per toolchain release; in CI, an obligation proven by one solver is re-proven by the other; proof certificates checked locally before stage 5 |
| The IR export the prover reads | the parity fixture of condition (c): T0 evaluates the same exported nodes |
| The VC generator in `wj-prove` | every elision rule ships with mutants; refuted contracts are replayed, and a replay that does not fail flags a VC generator bug |
| The SMT-LIB printer | the same mutants, plus a round-trip fixture: printed queries parse back to the same terms |
| The model parser | trusted for diagnostics only: only an `unsat` answer removes a check, and a wrong model shows up as a replay that does not fail |
| The on-disk cache | entries are content-hashed and keyed (section 5); a mismatch is a miss, never a verdict; verdicts from other machines never remove checks |
| The interpreter that runs `wj-prove`, which ships interpreted-first | the interpreter's own parity suites; `wj-prove` gets a compiled-build parity run in CI |
| The contracts of standard-library functions written in Rust | tested against their implementations in stage 2; stage 4 replaces them with proofs, under a ratchet that may only shrink |
| `extern` declarations ([ADR-0012](../adr/0012-rust-interop-boundary.md)): which arguments foreign code may write | an argument declared writable is checked after the call and every return is checked as a constructor (section 4.2); a write through an argument declared read-only is undefined behavior in the generated Rust, so it is a defect of the declaration, found by the same tests against the implementation as the standard library's contracts |
| The `@runtime` declarations of std (section 3a): the `owned` flag, and the `@pure` or `@effect` facts of an opaque runtime function | the set-equality gate ties each declaration to a binding; an `owned` flag or an effect fact that the implementation contradicts is a defect of the declaration, found by the same tests against the implementation as the standard library's contracts |
| `unsafe` blocks | every row applies to the statements inside one; a write it makes through a raw pointer, off every access path, is a defect of the block, found by the same tests as the `extern` declarations; at `"proven"` a function that contains one is outside the subset, so no proof rests on it |
| The code generators for elided forms, and the JIT's fact consumers | mutants: a check removed without a proof must turn a must-panic program into one that does not panic, and the gate fails if that goes unnoticed |

### 4.5 Effect on optimization, and the measurement plan

The direct saving per check is small, since a predicted branch is cheap. The larger effect is on what LLVM can do with
a loop: a panicking branch inside a loop is a side exit, and side exits block vectorization of reductions (`s += v[i]`)
and of loop bodies that write memory (section 4.3 has the measured cost in Rust). For bounds checks the expected gain is
smaller: the note in `docs/optimization/PASSES.md:170` says LLVM already removes them in the kernels that work looked
at, though that is a design note, not a measurement record. The interpreter gains as well, because the same proven facts
let its JIT skip guards the way `bounds_elide.rs` does today (section 4a).

**Measurement plan (hypothesis until measured).**

- Programs: `benchmarks/rust_parity/wj/` (sieve, histogram, insertion_sort, matmul, byte_hash, collatz, vec_fill, nbody),
  each annotated with the contracts a careful author would write, and `bench/interp/` for the interpreter.
- Arms: release default, release at `"proven"` with elision, release with `--unchecked-arithmetic` (the upper bound for
  overflow), and the hand-written Rust in `benchmarks/rust_parity/rust/`.
- Metrics: instructions retired (the decision metric, because load does not move it), median wall time, checks
  remaining in the generated Rust (counted from the emitted source), loops LLVM reports as vectorized, and compile time
  and peak memory for each arm.
- Noise: the rule of section 5.
- Records: numbers go to `docs/generated/measured.json` from a CI job, with commit and command. None are typed into
  prose.
- Interpreter hypothesis (section 4a): run `scripts/interp_compare.sh` on the `bench/interp/` kernels with and
  without proven facts, and separately with the JIT off (`--no-jit`, `src/interpreter/runner.rs:188`). The prediction is
  a gain near zero in the closure engine and a measurable one with the JIT on. Also record the JIT counters for exits,
  shadow stores and elisions per kernel. If the closure engine gains as much as the JIT, the hypothesis is wrong and
  section 4a is revised.
- Kill criterion for performance claims: if elision does not beat the release default beyond noise on any program,
  elision still ships (it removes dead checks and costs nothing at run time), but the documentation makes no speed claim.

## 4a. The interpreter and its JIT

Windjammer runs interpreted first, so the interpreter is where contracts meet most programs before anything is
compiled. It plays four roles here: it checks contracts at run time, its JIT drops guards that proofs make dead, it
uses contracts as a parity oracle against compiled code, and it gives agents the fastest loop.

**Checking contracts at run time (T0).** Today the interpreter ignores the contract decorators (section 0). Stage 1
makes both engines check them, with the same reports as the generated Rust and in the order of section 3. `old(e)` needs
a snapshot taken on entry, and the cost of that snapshot decides whether contracts can stay on in interpreted runs:

- Snapshot only what the postconditions name. The VC generator and the T0 lowering share the list of `old(..)` subterms
  of each `@ensures`; the interpreter evaluates exactly those on entry, not the whole argument.
- Snapshot by sharing. A vector is `Value::Vec(Rc<VecBody>)` (`src/interpreter/value.rs:260`) and a struct
  `Value::Struct(Rc<StructVal>)` (`src/interpreter/value.rs:262`); every write goes through `Rc::make_mut`
  (`src/interpreter/builtins/seq.rs:23`). Since `old` accepts only structurally owned types (sections 2 and 3a),
  sharing has the meaning of a deep copy, and the copy happens only if the body writes `v` while the snapshot is
  alive.
- **Sharing is not free in the JIT.** `old(v)` raises the reference count. The JIT's read views refuse a shared body
  (`src/interpreter/resolved/jit/rt.rs:338`, `strong_count != 1`), and so does row building
  (`src/interpreter/resolved/jit/rows.rs:147`). So a whole-collection `old(v)` silently drops the function out of the
  fast paths, and the first write pays an O(n) `make_mut` copy. A lint on whole-collection snapshots says so and
  suggests the narrow form (`old(v.len())`, `old(v[i])`); a scalar snapshot is one register held to the return.

**Proven facts drop guards in the JIT.** The JIT already removes guards it can prove itself, with local, hand-written
proofs. Each elision rule is a soundness argument written at the top of its file, and each ships with mutants:

- Overflow. An integer `+`, `-` or `*` in machine code is `sadd_overflow` and friends followed by `bail_if`
  (`src/interpreter/resolved/jit/lower_expr.rs:350`, `:355`), which leaves machine code when it fires
  (`src/interpreter/resolved/jit/lower.rs:848`). `ovf_elide.rs` removes that check for one shape only, a `while`
  counter increment under `j < e` (`src/interpreter/resolved/jit/ovf_elide.rs:1`). A proven `@ensures` or loop
  invariant that bounds a value generalizes this to any arithmetic the solver can bound.
- Bounds. `bounds_elide.rs` removes a row access's compare and exit where `j < L` is proved inside a versioned fast copy
  (`src/interpreter/resolved/jit/bounds_elide.rs:1`, with loop versioning in `hoist.rs`). A `@requires(i < v.len())`
  proven at every call site supplies that fact. A JIT bounds elision is a memory-safety question, not a wrong number
  (`src/interpreter/resolved/jit/bounds_elide.rs:8`), so until stage 5 a contract fact only feeds a hoisted guard at
  loop entry; it never removes the last check.
- Option and type speculation. A map lookup in machine code speculates the value's type at entry, and a value of another
  type fails the helper and returns to the closure engine (`src/interpreter/resolved/jit/lower_map.rs:4`). An `expect`
  on a value proven `Some`, or a type fixed by a contract, removes the branch and its exit.

Every guard that goes is also an exit that goes. An exit records every variable in scope (`Exit`,
`src/interpreter/resolved/jit/lower.rs:55`, with `spills` at `:58`) so the closure engine can resume from that statement
(`src/interpreter/resolved/jit/osr.rs:1`). **The rest of this paragraph applies only once inline-step ships:** inside an
inlined step call an exit also carries the callee's frame (`CalleeExit`, `src/interpreter/resolved/jit/lower.rs:76`),
but inlining is behind the debug switch `WJ_JIT_INLINE_STEP`, off by default
(`src/interpreter/resolved/jit/inline_step.rs:1`). There, shadow stores keep each callee variable's latest value in
the spill buffer, and every store that reaches an exit has to stay (`src/interpreter/resolved/jit/shadow.rs:1`); debug
builds and `WJ_JIT_SHADOW_CHECK` verify them at each exit (`src/interpreter/resolved/jit/shadow.rs:19`), and the approved
resume ticket for those exits is still to be built (`docs/design/interp-soundness/inline-exit.md`). Fewer exits then mean
fewer spills kept live, shorter live ranges, smaller resume records and fewer surviving shadow stores.

The JIT reads the same facts as code generation, from the IR (section 7), under the same soundness rule (section 4.1).
It takes only proven facts, never T1 results. Each consumer gets mutants in the style the JIT already uses.

**Where the payoff lands (hypothesis).** In the closure engine, a check is a few instructions beside the cost of
dispatching each statement, so removing it should barely register. The resolved engine already does integer arithmetic in
`i64` and falls back only at an edge (`src/interpreter/resolved/fast.rs:1`), so its checks are cheap. In machine code,
dispatch is gone and the guard plus its exit is a large share of a tight loop. The hypothesis is that nearly all of the
interpreter's gain arrives through the JIT. It is a hypothesis until the measurement plan in section 4.5 records it.

**Contracts as a parity oracle.** Today parity between the interpreter and compiled code is judged on output: the
kernel comparison runs every program on the walker, the resolved engine and the generated Rust, and reports a mismatch
instead of a time (`scripts/interp_compare.sh:15`). With contracts checked by both engines, a divergence usually trips
a contract before it reaches the output, so it arrives as a named violation, such as `deposit: @ensures(account.balance
== old(account.balance) + amount)` with the failing frame's locals (`src/interpreter/failure_locals.rs:1`), at the
function where the engines first disagree. That beats a diff of the last line printed. Parity runs use the reference
level (every contract checked, a debug build on the compiled side), so release builds are unaffected.

**The agent loop.** Two uses follow from the interpreter starting with no compile step:

- Replay counterexamples. When the solver refutes a contract, its model gives concrete arguments. The prover writes them
  as a regression test case, and `wj test --interpret --filter <case>` runs it straight away with contracts on. The
  agent gets a concrete trace (the violated clause, the locals, the line) in the same JSON as any run-time error, not
  just a solver model. A replay that does not fail flags a VC generator bug, which is itself a gate.
- Check now, prove in the background. While the agent edits, it runs the program and its tests interpreted with every
  contract checked, and proofs run in the background on the per-function cache (section 5). A refutation arrives as a
  diagnostic on the next check. The agent never waits on the solver to learn whether its edit runs.

## 5. Compilation cost

Compile time and memory are product features, and weak machines must stay usable.

- **Off by default.** At the default level no solver runs. The added cost is parsing and type-checking the contract
  expressions and lowering T0 checks, bounded by the stage 1 build-cost gate (section 9).
- **The level** is the one setting of section 3.
- **Per-function cache and fact key.** The rule: the key covers everything the VC generator read to produce the
  verdict. The VC generator reads program facts only through one query interface that records each read, and the key
  is the hash of the recorded reads, so a fact the key leaves out is a missing read, not a forgotten list entry. For a
  function `f`, the recorded reads, and so the key, are exactly the rows below. The table is the specification the
  stage 3b mutation fixture is written from, so it is never narrower than the rule: a recorded read that no row names
  fails that fixture.

  | Part of the key | Content |
  |---|---|
  | `f` itself | the IR hash of `f`'s body and contracts |
  | Every function whose contracts the proof read, at any depth | its signature and the IR of its contracts (`@requires`, `@ensures`, `@decreases`, and the type invariants of its parameters, section 4.2); its inferred write set (the ownership mode of each parameter, `MutBorrowed` today and `edit` later, and whether it touches shared mutable state, section 3a); and its inferred effect set (the ADR-0021 facts). This covers each direct callee; each spec function that `f`'s own `@requires`, `@ensures`, `@decreases` or loop invariants call through its contracts; each spec function inside a callee's `@ensures` that the proof assumed; and, recursively, each spec function inside any contract read this way |
  | Each spec function whose body the proof inlined, transitively | the IR hash of its body, and the same write set and effect set, which must be empty for the inlining to be legal |
  | Each assumption the proof used | the assumption and its justification: the key of the fact that proved it, or "checked at level L". For a spec function used through its contracts, this includes the facts of its absence of faults and its termination (section 2a), which can only be proven, never checked |
  | Each type the proof reads | its definition and its invariant |
  | Semantics | the encoding version: the content hash of the `wj-prove` build (its sources, its locked dependencies, and the `wj` build that runs it interpreted), never a hand-bumped number, so any change to the VC generator, the encodings of section 2a or the SMT-LIB printer invalidates every fact. The meaning of the IR it reads is covered by the IR hashes above, which the compiler computes over the lowered contract nodes |
  | Build | the target (for the `usize` width), the package's contracts level, and the solver's name, version and resource limit |

  A function's inferred write and effect sets are computed from its body and its callees' sets, so an edit to a body
  invalidates exactly: that function's own facts; the facts of every caller that inlined it as a spec function; the
  facts of every function whose proof assumed one of its facts (a spec function's absence of faults or termination
  included); and the facts of every caller of a function whose write set or effect set the edit changed. An edit that
  leaves all of these alone (the usual case: a body changes, its contracts, sets and proven facts do not) re-proves
  only that function. Editing a contract invalidates every function whose proof read it, at any depth, and a change in
  a verdict invalidates every fact that assumed it. A fact whose key does not match the build is ignored. Stage 3b
  gates the rule with a mutation fixture that edits each row's input in turn, a one-byte change to a `wj-prove` source
  file included, and fails unless the key changes.
- **Deterministic limits.** Each obligation gets a solver resource limit (Z3's `rlimit` parameter,
  https://github.com/Z3Prover/z3/blob/master/src/params/context_params.cpp; cvc5's `--rlimit-per`,
  https://github.com/cvc5/cvc5/blob/main/src/options/base_options.toml), not a wall-clock limit, so the same program gets
  the same verdict on a fast machine and a slow one.
- **Safety nets only delay a verdict.** Two caps exist as safety nets, not as limits: the wall-clock cap and the
  memory cap. Neither stops at the same point on every run (wall time depends on the machine and its load; cvc5 has no
  memory option and is stopped by polling its resident size, and Z3's `memory_max_size` counts allocations that are
  not specified to match across builds and platforms). So a stop by either is never a verdict and is never cached as
  one: the function gets no elision on this build, the build report lists it as "verdict delayed by the wall-clock
  cap" or "verdict delayed by the memory cap", and the build is marked not reproducible, which CI's reproducibility
  check treats as a failure. After a wall-clock stop the proof finishes in the background under its resource limit,
  and the next build uses that deterministic verdict. A memory-cap stop means the resource limit allowed more memory
  than the cap, which is a calibration bug: the note says so, and stage 3b's calibration rule lowers the resource
  limit until the fixtures never reach the cap.
- **Timeouts never accept.** A timeout, an exhausted budget or an unknown result is T0, every time.
- **Interpreted runs never wait.** `wj run` interprets with T0 checks. Proving happens in `wj check` and release builds
  at `"proven"`, or in the background, as `--speculate` does for compiled builds today (ADR-0033).
- **No solver installed** means T0 and T1 for everything, with one note per build saying so.

**Budgets.** Initial defaults, sized for an 8 GB machine. Stage 3b calibrates them on its fixtures (the rule: the 95th
percentile obligation uses at most a quarter of its limit) and records the calibration in `docs/generated/measured.json`.

| Budget | Default | When exhausted |
|---|---|---|
| Solver resource limit per obligation | 5,000,000 Z3 `rlimit` units, and the calibrated cvc5 equivalent | that obligation is unknown, reason "resource limit" |
| Obligations per function | 64 | the remaining obligations of the function are unknown, reason "function budget" |
| Solver resource total per build | 1,000,000,000 units | the remaining functions stay at T0, reason "build budget", by the deterministic order below |
| Wall-clock safety cap | 10 s per obligation, 120 s of solver time per build | the safety-net rule above: no verdict, not reproducible |
| Memory per solver process (safety cap) | 512 MiB: Z3's `memory_max_size` (https://github.com/Z3Prover/z3/blob/master/src/util/env_params.cpp); for cvc5, which has no such option, the `Solver` implementation polls the child's resident size and stops it above the cap | the safety-net rule above: no verdict and never cached, reason "memory cap", build not reproducible |
| Concurrent solver processes | the smaller of the job cap (`WJ_TEST_JOBS`, else the core count) and free memory divided by the per-process cap, at least 1 | a machine under memory pressure proves fewer obligations at once; it never proves differently |

Every exhausted budget produces one note per build that counts the obligations left at T0 and names the budget.

**The build budget is deterministic, warm or cold.** Functions are proven in one fixed order, a total order:

- callees before callers in the call graph, with each strongly connected component as one unit placed by its
  smallest member;
- ties broken by the fully qualified item path from the resolver: the package, the module path, for a method the
  impl's self type with its generic arguments and, in a trait impl, the trait path with its generic arguments, then
  the item name. `A::new` and `B::new` in one module, or two impls of one trait method, differ in this path;
- a final tie-break by the hash of the item's signature. Two items with one path and one signature are already a
  resolver error (a duplicate definition or overlapping impls); if one ever reaches the prover, the build stops with an
  internal error rather than pick one;
- inside a function, obligations in the order of the IR nodes that generate them, which also decides which ones the
  per-function budget leaves unknown.

Paths compare byte-wise, lexicographically, on their canonical UTF-8 spelling: segments joined by `::`, generic
arguments printed in the resolver's canonical form, with no locale and no Unicode collation involved, so a shorter path
that is a prefix of a longer one comes first. Signature hashes compare as unsigned byte strings. "Smallest member" above
means smallest by this same comparison. A strongly connected component is proven as one unit, but its members are
committed one at a time, in this same order, so the commit rule below has an order inside a unit too.

Solver processes may run concurrently, but the budget is charged in this order, never in completion order: each
result is committed when every function before it in the order has been committed, its `rlimit_used` is added to the
total then, and a result whose turn comes after the budget is exhausted is discarded, never used and never cached. A
machine with more processes therefore wastes at most the work in flight past the budget and never proves a different
set. A cached verdict is charged against the build budget at the `rlimit_used` recorded with it, exactly as if it had
been proven again. So the set of functions proven within the budget, and the elisions of the build, depend only on
the program and its settings, never on what the cache holds, on the number of processes or on which one finished
first; the cache saves time, not budget. Functions past the budget are not proven in the background, because their
verdicts could never be used without changing the output; the note names the budget and counts the functions it left
at T0. Only the two safety nets delay a verdict, and such a build is marked not reproducible (above).

**Noise.** Every gate in this page that says "beyond noise" uses this rule:

- **Build time and peak memory.** Alternate the parent binary and the candidate run by run on the same corpus, each run
  with a fresh cache directory, and take the minimum of at least 5 runs per side. The budget is fixed before the first
  run. The noise bar is the larger of 2% and three times the spread of an A/A pair (the same binary run against itself).
- **Run time.** Instructions retired are the decision metric. Wall time is the median of 11 alternating runs on a machine
  whose CPU idle was checked before the run, reported beside it. A difference counts only if it is larger than the
  larger of 1% and three times the A/A spread.
- **Pilots** use the rule in section 6.9.

## 6. Agents

### 6.1 Spec first

The agent sheet (the pilot packs in `bench/agent-dx/packs/`) gains one step: write `@requires` and `@ensures` for each
function the task describes, then the body. The contract is the task statement written as code. It is shorter than
prose and it can be checked.

### 6.2 Counterexamples as the feedback format

A refuted contract (T2) or a failing generated case (T1) carries concrete inputs. The agent's next step is mechanical:
run that input, read the values, fix the body or the contract. Localized, concrete feedback is what moves agent success
rates in published work: placing the missing fact where the verifier error points reached 56.6% of required assertions
(Laurel, https://arxiv.org/abs/2405.16792), and feeding back the failed implication reached 93.1% on loop invariants
(LORIS, https://arxiv.org/abs/2605.17914). The JSON in section 6.7 carries the obligation that failed, the place, the
facts the prover had, and the concrete states, capped in size and versioned with the toolchain, since prompts tuned to
one verifier release lost accuracy on later ones (ExVerus, https://arxiv.org/abs/2603.25810).

### 6.3 The model guesses, the solver checks

When a loop's obligations are unknown for lack of an invariant, the diagnostic says so and lists the facts the prover
already has. The agent proposes an `@invariant`, and the solver either proves it (initiation and preservation) or
refutes it with a state that breaks it. A wrong guess costs one round trip and can never make a wrong program pass. On a
refutation, the diagnostic's `ask` field always requests a *new* invariant given the counterexample, never a repair of
the old one: generating an invariant succeeded up to 78% of the time against 16% for repairing one
(https://arxiv.org/abs/2511.06552). This pairing of a model with a verifier is the one AutoVerus
(https://arxiv.org/abs/2409.13082) and Laurel rely on.

### 6.4 Contracts as the interface between agents

One agent writes the signature and the contract, and another writes the body. The body is accepted when its contracts
are proven, or tested at T1 when proving is off, **and the contract it was handed is unchanged** (section 6.8). The
handoff is the contract, not a paragraph.

### 6.5 Compact context: the outline view

An agent working on a caller needs only the callee's signature and contracts. A proposed `wj outline <path>` prints, per
module, the signatures, types and contracts without bodies. It replaces reading whole files, and its token cost is
measured with the ADR-0037 token proxies, as the `sheet` lever (ADR-0037 L7) is. Context from type definitions is what
helps models fill holes (Hazel and ChatLSP, https://arxiv.org/abs/2409.00921). A hole query, `wj hole file:line` (the
expected type, the bindings in scope, the callee contracts and the known facts at that point), follows after beta.

### 6.6 Review shifts to specs

A reviewer reads the contract diff, its classification (section 6.8) and the tier report. Bodies whose contracts are
proven need less line-by-line reading. Bodies at T0 get the usual review.

### 6.7 Machine-readable diagnostics

Each contract diagnostic in `wj check --json`, in `wj test --json`, and in the run-time report of
`wj run --error-format json` carries a `contract` object. Stage 1 adds it to `docs/diagnostics-schema.json` as a schema
definition, not an example. Its fields:

| Field | Type | Values |
|---|---|---|
| `kind` | enum | `requires`, `ensures`, `loop_invariant`, `type_invariant`, `decreases` |
| `expr` | string | the contract as written |
| `tier` | enum | `checked`, `tested`, `proven` |
| `verdict` | enum | `holds`, `violated` (T0 and T1), `proven`, `refuted`, `unknown` (T2), `ill-defined` (any tier) |
| `obligation` | enum or null | `well_definedness`, `initiation`, `preservation`, `postcondition`, `precondition_at_call`, `bounds`, `overflow`, `division`, `shift`, `termination` |
| `reason` | enum or null | for `unknown` only: `outside_subset`, `shared_mutable_state`, `nonlinear`, `float`, `no_invariant`, `resource_limit`, `function_budget`, `build_budget`, `memory_cap`, `wall_clock_delay`, `no_solver`, `type_invariant_not_assumed`, `spec_function_not_total`. `memory_cap` and `wall_clock_delay` come from the safety nets of section 5: never cached, and the build that reports one is not reproducible. `spec_function_not_total` means a spec function's absence of faults or termination is unknown (section 2a) |
| `at` | span | the failing place; for an unknown loop obligation, the loop head, where a missing invariant goes |
| `call_site` | span or null | for a `requires` blame: the call that broke it |
| `known_facts` | list of strings | the facts the prover had at `at`, as Windjammer expressions |
| `counterexample` | object or null | `inputs` (parameter name to value), `old` (snapshot subterm to value), `result`, and for a loop invariant `iteration` with the `state_before` and `state_after` of the failing step: a loop invariant is refuted by a state, not by inputs |
| `ask` | string or null | for an unknown or refuted loop invariant: "propose a new invariant that excludes this state" |
| `replay` | string or null | a command that reruns the counterexample, such as `wj test --interpret --filter abs_counterexample_1 src/abs_test.wj` |
| `solver` | object or null | `name`, `version`, `rlimit_used`, `cached` |
| `format_version` | integer | bumped with any change to this object, and gated |

**Value literals.** Values are Windjammer literals in strings, so they paste into a test unchanged: integers in decimal
(`"-3"`), strings quoted (`"\"abc\""`), `Vec` as `"[1, 2, 3]"`, `Option` as `"Some(4)"` or `"None"`, enums as
`"Color::Red"` or `"Shape::Circle { r: 2 }"`, structs as `"Page { capacity: 4, used: 5 }"`, maps as
`"{\"a\": 1, \"b\": 2}"`. The whole counterexample is capped at 2,000 characters; a longer value is cut with its length
stated, and the replay command still reproduces it.

```json
{
  "code": "(assigned in stage 1)",
  "severity": "error",
  "message": "@ensures refuted",
  "contract": {
    "kind": "ensures",
    "expr": "result > 0",
    "tier": "proven",
    "verdict": "refuted",
    "obligation": "postcondition",
    "reason": null,
    "at": "abs.wj:5",
    "call_site": null,
    "known_facts": [],
    "counterexample": { "inputs": { "x": "0" }, "old": {}, "result": "0" },
    "ask": null,
    "replay": "wj test --interpret --filter abs_counterexample_1 abs_test.wj",
    "solver": { "name": "z3", "version": "(pinned per release)", "rlimit_used": 1200, "cached": false },
    "format_version": 1
  }
}
```

### 6.8 Spec integrity

Section 6.4 accepts a body when its contracts hold, which is exactly the reward that published work shows agents gaming:
verifier harnesses with cheat checkers still measured up to 39.1% hackability on DafnyBench
(https://neurips.cc/virtual/2026/171449), models write preconditions of `True` and drop key postcondition constraints
(Verina, https://arxiv.org/abs/2505.23135), and DafnyBench forbids changing a spec for this reason
(https://arxiv.org/abs/2406.08467). The gate has four parts:

1. **Classify every contract change.** `wj check --contract-diff <git-ref>` compares each function's contracts with
   those at `<git-ref>` and reports `weakened`, `strengthened`, `equivalent`, `changed` or `unknown` in `--json`. In
   stage 1 and 2 the classification is syntactic (`equivalent` only for identical text, `changed` otherwise). From
   stage 3b the solver decides it: `old_requires ⇒ new_requires` and `new_ensures ⇒ old_ensures` make a change a
   strengthening; the reverse, a weakening. Review shows the result next to the diff.
2. **A handed-over contract is frozen.** When one agent hands a contract to another (section 6.4), a change classified
   as anything but `equivalent` or `strengthened` fails the handoff check, and needs the contract author's or a
   reviewer's approval.
3. **Vacuous contracts are reported.** The T1 mutation score (section 3) reports a contract that kills no mutant of its
   body (the PROBE idea, https://aclanthology.org/2026.findings-acl.683.pdf).
4. **A lint for trivial contracts.** `@ensures(true)` and any postcondition that holds without the body (it follows from
   `@requires` and the types alone), and any `@requires` that no generated input satisfies (from stage 3b, that the
   solver proves unsatisfiable), are warnings with the reason.

The shipped `abs` example (`examples/decorator_syntax_examples.wj:105`) is the first fixture: its false postcondition
must be reported, and a "fix" that weakens it to `@ensures(true)` must be flagged by parts 1 and 4.

### 6.9 Pilot

This ties to the Wj-verify-loop arm of pilot 7 (sheet `bench/agent-dx/packs/pilot7/sheet_v3.md`: one command,
`wj run --verify`). In pilot 7's validation, failures came from hidden edge cases, not from compile errors
(`docs/adr/0037-agent-cost-levers.md:116`), which is the kind of failure contracts are meant to catch.

- **When it can run.** After stage 2. Before stage 1 the interpreter ignores contracts, and before stage 2 neither
  `wj test` nor `wj run --verify` generates anything from them, so an earlier run would measure only the cost of
  writing contracts that nothing checks.
- **Arms.** **Wj-verify-loop** (the current sheet) against **Wj-verify-loop with contracts** (the same sheet plus "write
  `@requires` and `@ensures` first; `wj run --verify` also tests them"). After stage 3b, a third arm adds
  `--contracts proven`.
- **Tasks.** The pilot 7 set from `bench/agent-dx/tasks_set3/`: t103, t104, and t302 through t309
  (`docs/adr/0037-agent-cost-levers.md:113`), each with an independent oracle and hidden vectors. The task files are
  frozen for the pilot; a clarified task gets a new id.
- **Trials.** With haiku, the model whose results were valid in pilot 7. Iterate there before spending on larger
  models. The number of tasks and of trials per task is not fixed here: the null simulation of the noise rule (below)
  chooses it. It simulates both arms from pilot 7's per-task haiku pass rates and picks the smallest design whose
  gate has a false-pass rate of at most 5% under no true difference and at least 80% power at a true pass-rate gain of
  0.10. Ten tasks at 5 trials (USD 10) is the starting candidate; if the simulation shows it underpowered, the task set
  grows first, from the other tasks in `bench/agent-dx/tasks_set3/` that have an independent oracle and hidden
  vectors, since tasks, not repeated trials, carry most of the power of a paired bootstrap over tasks.
- **Budget.** USD 0.10 per trial, the pilot 7 haiku cap (`docs/adr/0037-agent-cost-levers.md:118`), enforced by the
  runner as a hard stop; USD 12 for the whole pilot, including the free offline validation and one calibration run.
  If the design the simulation picks costs more than USD 12, the pilot waits for the owner to approve the larger
  budget; it never runs underpowered to fit the cap.
- **Metrics.** Hidden-vector pass rate, wrong-but-runs count, tokens (input, output, cache), turns, contracts written,
  contracts weakened (section 6.8), and failures caught by a contract before the oracle saw them. The last is counted
  by a script from the `contract` objects in each trial's `--error-format json` stream, never by hand.
- **Noise rule.** Before any paid trial, the analysis script runs on null simulations and its false-pass rate is
  recorded. The pass-rate difference is a paired bootstrap over tasks (10,000 resamples, fixed seed). A task at floor
  or ceiling in both arms is reported as giving no power, not as a tie.
- **Gate to proceed.** The contracts arm passes if the 95% lower bound of its pass-rate difference is at least -0.05,
  and the 95% upper bound of its median-token ratio is at most 1.15. If contracts cost tokens without moving the pass
  rate, the sheet keeps them optional and the pilot moves to harder tasks.

## 7. Architecture

| Part | Where | Notes |
|---|---|---|
| Parser | the existing decorator path, plus decorators before loop statements | `@decreases` and `@runtime` join the registry (`src/decorator_registry.rs`); `result` and `old` are resolved on the AST under the clash rules of section 2 |
| Checker | the analyzer | each spec is a `bool`; effect-free via the ADR-0021 facts; write-free and framed by the rule of section 3a; `old` and every read of a type invariant only on structurally owned types (section 3a); well-definedness and spec-function termination (section 2a) |
| IR | contract nodes in the existing IR (`src/ir/`), the semantic layer of ADR-0017 if it is accepted | one lowering, read by the Rust backend, the other backends and the interpreter; type-invariant checks at constructor and store sites, and the published duplication table that the Rust backend prints clones from and the interpreter reads, keyed by AST node until bodies are lowered (section 4.2); the text substitution at `function_wrapping_generation.rs:500` is deleted |
| Prover | a Windjammer package, `wj-prove`, in the ecosystem, interpreted-first | reads the compiler's IR export, computes weakest preconditions per function, writes SMT-LIB 2 |
| Solver interface | a `Solver` trait in `wj-prove`: `check(query, limits) -> Proven \| Refuted(model) \| Unknown(reason)` | the implementations start a `z3` or `cvc5` process and talk SMT-LIB over stdin and stdout, under the budgets of section 5; the process runs under an ADR-0021 `process` grant for that program only |
| Facts | proven obligations published as IR facts, as `src/ir/numeric_facts.rs` does for widths | codegen and the interpreter JIT read facts; neither runs a solver; each fact carries its key and assumption set (sections 4.1 and 5) |
| Cache | the compiler's cache directory, keyed as in section 5 | local only for removing checks (open question 5) |

We own every interface. The solver sits behind our trait, speaks a standard text format and runs as a separate
program, so swapping Z3 for cvc5, or for a solver written in Windjammer later, changes one implementation. No
verifier's code is vendored or copied. The design draws only on published ideas:

- **Dafny**: `requires`, `ensures`, `invariant` and `decreases`, `old`, well-definedness of specs, and modular
  verification through an intermediate verification language (Boogie);
- **Verus**: verifying Rust-like code with SMT, and using ownership to avoid heap reasoning;
- **F\***: refinement types and SMT discharge;
- **Prusti**: contracts on Rust functions, and ownership-based framing;
- **Liquid Haskell** and **Flux**: decidable refinement logic, and inferring refinements instead of asking for them;
- **SPARK**: proving the absence of run-time errors, removing the checks that are proven, mathematical integers in
  assertions, and adoption in levels;
- **Why3**: weakest-precondition generation, and several provers behind one interface;
- **HotSpot and Graal**: loop predication and guard hoisting.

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
  come first in stage 3b and are proven in stage 4.

## 9. Rollout ladder

Prerequisites, stated once:

- **The `edit` parameter marker is not a prerequisite.** No stage needs it. `old` and the write set (sections 2 and 3a)
  read ownership facts (`MutBorrowed`) today and the explicit marker once its own ADR is accepted and it lands; the
  rules do not change.
- **ADR-0050** (the contract semantics) is accepted before stage 1 merges.
- **Expression-level IR ([ADR-0017](../adr/0017-semantic-ir-for-all-backends.md)) is not a prerequisite of stage 1.**
  Run-time checks reach every duplicate through the type's own impls and the published duplication table (section
  4.2). It is a prerequisite of one thing in stage 3b: the coverage fixture of section 4.2 stays red, and T2 assumes
  no type invariant, until it lowers every expression that produces a value of an invariant type.
- **Stage 0, the pending fix PR**, lands before stage 1.
- **Stage 1T, the instantiation typer (section 3a, Generic code), is a prerequisite of the `StructurallyOwned` bound**,
  with its own gate in the table below. It is a front-end pass in `src/typing` and needs no expression IR. Stage 1 may
  land its other parts first, but the bound, its fixtures and its mutants merge only on top of 1T.

| Stage | Scope | Gate that can fail |
|---|---|---|
| 0. Fix today's contracts (pending fix PR) | the three known defects of section 0, in today's codegen | must-fail: an early `return` and a `?` that violate `@ensures` panic; must-pass: a range quantifier in `@requires` and a `Vec` parameter in `@ensures` compile and check |
| 1T. Instantiation typer | the pass of section 3a in `src/typing`: forward typing from declared types, every instantiation site (calls, path calls, struct literals, generic impl methods, functions named as values, coercions to `dyn`, impl selection), the three-valued result with unknown refused, the published site facts; the interpreter's eager load-time check | **agreement:** under a test-only flag the backend prints the typer's type arguments as a turbofish on every generic call and path call it typed, over `examples/` and `benchmarks/rust_parity/wj/`, and rustc must compile the result and the program print the same output, so a type argument the typer gets wrong is a rustc error; **fail closed:** must-fail fixtures `let x = Default::default(); takes_atomic(&x); let w = wrap(x);` (refused as unknown, naming `x`), `let f = wrap; f(AtomicI64::new(0))` (refused at `let f = wrap`), `Box2::new(AtomicI64::new(0)).wrap_it()` on a generic impl, an `impl Store for Mem` whose `put<U>` infers a bound that the bodiless trait method does not declare (refused at the impl), `let s: Box<dyn Store> = Box::new(Box2 { t: AtomicI64::new(0) })` with the bound lifted onto `impl<T> Store for Box2<T>` (refused at the coercion), and `fn use_store<X: Store>(x: X)` called with a `Box2<AtomicI64>`, each with the same text in both engines; must-pass `let f = wrap; f(5)`; **interpreter:** the same must-fail fixtures stop `wj run` before the first statement (a counting fixture prints nothing), and an internal failure injected into the typer stops the run instead of admitting it; **unknown sites:** the count of sites refused as unknown over `examples/` and `benchmarks/rust_parity/wj/` is recorded in `docs/generated/measured.json` with a ratchet that may only fall |
| 1. Syntax and run-time checks | IR contract nodes; interpreter and compiled parity; loop decorators (AST field, grammar, formatter, labels); `result`/`old` on the AST with the clash rules; spec semantics of section 2a (mathematical integers, well-definedness, spec-function termination); framing and write-set checks; the removal table with its `wj fix` rewrites; one run-time module; the `contract` schema object; `wj outline`; the trivial-contract lint and syntactic contract diff (section 6.8); the structurally owned type rule (section 3a), with the `@runtime` decorator on every runtime-supplied std declaration and the inferred `StructurallyOwned` bound on top of stage 1T; the published duplication table, the one helper that prints clones, the interpreter's `duplicate` routine with the `@dup` rows (including the Rust-only `@internal` rows that close the set) and `duplicating` registrations, and the `mem::take` refusal for invariant types (section 4.2); SPEC-TRT-005 and SPEC-ATTR-002 amended with their examples (ADR-0050 Consequences) | must-fail fixtures run in both engines with identical reports: `abs` with `@ensures(result > 0)` called with `0`; an early `return` and a `?` that violate `@ensures`; a loop invariant broken on the third iteration; a type invariant broken on each write path of section 4.2; for `Bag { inner: Inner }` where `Inner` has its own invariant, a write inside a method of `Bag` that breaks `Inner`'s invariant through `self.inner`, once per form (`self.inner.x = 5`, `self.inner.items.push(x)`, `inc(edit self.inner.n)`), reported at that statement and not at the exit of the method; `self.clone()` taken while `self` is mid-update; `fn dup(b: Bag) -> Bag { b.clone() }`, not a method of `Bag`, called as `self.snapshots.push(dup(self))` while `self` is mid-update, reported at the clone inside `dup`; `@derive(Copy)` on a type with `@invariant` (compile error, with the `wj fix` that drops `Copy`); for `@invariant(self.lo <= self.hi) struct Span { lo: int, hi: int }`, which is not `Copy` though its fields are, `self.lo = 10; log.push(self); self.lo = 0` in a method of `Span`, reported at the push as an inferred clone whatever the receiver mode, and `self.lo = 10; log.push(self)` as the method's last use of `self`, reported at the push as an inferred clone with a borrowed receiver and as a move with an owned one, the mode read from the emitted signature in both engines; one program per producer of an inferred duplicate in the section 4.2 table (a borrowed-to-owned clone, a reuse clone, a `.clone()` fallback) that duplicates a mid-update value, reported at the same statement in both engines; for `@invariant(self.cap > 0) struct Buf { cap: int, items: Vec<int> }`, whose derived `Default` has `cap` 0, `let b = self.buf; self.buf = Buf::default()` in a method of a type holding a `Buf`, reported at the reset in both engines; a generic `fn f<T: Copy>` called with `Span` (a Windjammer compile error that names the invariant, not a rustc error); a closure in a method of `Span` that writes `self.lo` past `self.hi`, reported at that write; an `@invariant` that reads through a `RefCell` (compile error); `@invariant(self.n.load(Ordering::SeqCst) <= 10) struct C { n: AtomicI64 }` (a compile error that names the read of an atomic, so the `fetch_add` case of section 4.2 cannot be written); an `@invariant` that reads a `Mutex<int>` field (compile error); `Wrapper<AtomicI64>`, where the invariant of `Wrapper<T>` reads its `T` field (a compile error at the instantiation); `fn wrap<U>(u: U) -> Wrapper<U> { Wrapper { t: u } }` called as `wrap(AtomicI64::new(0))`, where `Wrapper<AtomicI64>` is never written (a compile error at that call naming the inferred `StructurallyOwned` chain, the same text in both engines); `@invariant(self.r.float() < 0.9) struct S { r: Rng }`, where `Rng` has stand-in bodies (`std/random.wj:84-101`; a compile error naming the read of a `@runtime` type and the call of an opaque function); a struct with a `TcpStream` field read by its invariant, and a class holding a `ConcurrentMap<int, int>` read by its invariant (each a compile error naming the `@runtime` type); a spec that calls `shared_get` of `std::sync` (compile error: an opaque runtime function); `[self; 2]` in a method of `Span` while `self` is mid-update, reported at that statement in both engines, and one program per `duplicating` builtin of the closed set of section 4.2 (among them `resize`, `fill`, `repeat`, `concat`, `iter::repeat`, `cycle`, an iterator `clone`, `extend_from_slice`, `to_vec` on a list and on any value, `cloned`, `copied`, a container `clone`, the `OrderedMap` `clone`, `Rc::make_mut` on a shared handle and `sorted` on a collection) that duplicates a mid-update `self`, each reported at its statement in both engines; `fn fill(v: Vec<int>)` doing `v.push(1)` with `@ensures(v.len() == 0)`, which passes in both engines today; `@decreases` not decreasing; a spec that indexes out of range (`ill-defined`); a spec calling an effectful or writing function (compile error); `old` on a type with a `RefCell` (compile error); `old` on a struct with an `AtomicI64` field (compile error); a parameter named `result` (compile error with a fix). Must-pass: a parameter named `result_floor`; a range quantifier in `@requires`; a `Vec` parameter in `@ensures`; an `edit`/`MutBorrowed` parameter read as `old(x)` and as `x` in one `@ensures` gives the entry and exit values; `lo + hi` in a spec with both near `i64::MAX` holds; a method that calls `self.recount()` while its type invariant is broken, and restores it before returning, runs with no report in both engines; a `pub` function taking a `Vec` of invariant-carrying values checks no element at entry (a counting fixture); `@ensures(self.count >= old(self).count)` on a private method called on a mid-update `self` takes its snapshot with no report; a getter called from outside the type runs no exit check (a counting fixture); the program the `wj fix` for `@derive(Copy)` produces compiles and prints the same output in both engines, with the duplicates it needs inferred as clones; a method of a type holding a `Buf` field that moves it out and writes it back (`let b = self.buf; ...; self.buf = b`, the pattern the backend rewrites into `mem::take` today) runs with no report in both engines, though `Buf`'s `Default` breaks its invariant, and the generated Rust has no `mem::take` of it; `[s; 3]` for a `Span` value `s` compiles and runs the same in both engines (the parser reads it as a `vec!` repeat, which needs only `Clone`); for `enum List { Cons(int, Box<List>), Nil }`, an `@invariant` of a struct holding a `List` that reads it through a spec function, and `old` of a `List` parameter, both accepted (the coinductive rule of section 3a); `wrap(5)` compiles in both engines. **Duplication audit** (section 4.2): over the stage 1 fixtures, `examples/` and the conformance programs that use invariant types, no clone event in the compiled run without an enclosing table key, and the same (key, statement, type) event sequence in both engines; its corpus is generated, one program per `@dup` row and per named intrinsic. **Runtime-fact gate** (section 3a): read from the built `Registry` and from a probe crate that resolves every `rust` path, the `@runtime` declarations and the runtime bindings of both engines name the same set, apart from a declared `stub`. **Duplicating-builtin gates** (section 4.2): every registration on a kind that can hold a user value has a std row or is one of the two named intrinsics (an exhaustive match over `Kind`); the `@dup` rows plus the `vec!` repeat intrinsic and `iter::repeat` equal the interpreter's `duplicating` registrations; each row carries `@dup` exactly when its call with the non-`Clone` probe element fails rustc on `Clone`. **Build cost:** `wj check` and `wj build --no-cargo` over `examples/` and `benchmarks/rust_parity/wj/` at the default level stay within the section 5 noise rule against the parent binary (budget +2% time, +2% peak memory), recorded in `docs/generated/measured.json` with a ratchet; `wj run --interpret` start-up to the first statement over the same programs stays within the noise rule for programs with no contract, and within the cost of `wj check` for programs with one (the eager load check), recorded the same way |
| 2. Generated tests | constructive and type-directed generators, the give-up rule, shrinking, regression-case writing, `@property_test` moved onto them, T1 in `wj run --verify`, the mutation score, the handoff freeze | a seeded off-by-one in a contracted `binary_search` that the current `rand::random` generators miss is found and shrunk; a precondition that no input meets reports "could not generate", never a pass; a vacuous contract is reported; std contracts are tested against their Rust implementations. Then the pilot of section 6.9 runs |
| 3a. Inference before SMT | an interval and octagon analysis over the IR that generalizes P10, `ovf_elide` and `bounds_elide`, publishing ranges to `numeric_facts`; inferred `@decreases` and bounds invariants for `while lo < hi` and counter loops, so diagnostics ask only for what is missing; loop versioning and JIT late checks (section 4.3) | mutants for every new elision; a versioned loop's panic line and `locals` equal the checked loop's on a must-panic fixture; the build-cost gate as in stage 1 |
| 3b. Proofs and check elision | `wj-prove`, the `Solver` trait with Z3 and cvc5, the cache and fact keys, budgets, the `"proven"` level, JSON counterexamples with the T2 fields, solver-classified contract diffs, memory-safe elision forms only | the `abs` fixture is refuted with `x = 0` in JSON and its replay fails; a wrong loop invariant is refuted with a state; elision mutants turn a must-panic program into a passing one and fail the gate; a fact proven at `"proven"` is not used at `"requires"`, and a fact whose callee verdict changed is not reused (cache-key fixtures); with no solver, the build passes at T0; a cache hit runs no solver; each budget, when exhausted, gives its note and T0; a spec that uses a spec function whose absence of faults or termination is unknown keeps its check (reason `spec_function_not_total`), with a must-panic fixture whose spec function overflows; a default trait method, a function reached from a hot-reload run and a private function called from a generic body instantiated downstream keep their entry checks; in a `wj run --hot` run, a swap that makes `Bag::add` call `self.recount()` at a new point finds no fact of `recount` that assumed the invariant at its internal entry, and no fact anywhere in that run rests on an invariant assumption; the section 4.2 registry fixture over (write-path row) x (external entry, internal entry) x (static build, build that can load code), with each cell's expected check computed from clause 2 over the IR write node's access path, over every IR node kind by an exhaustive match, shown red when one classification is deleted, when a row's check is weakened (the `dup(self)` clone mutant), when an invariant type is made `Copy` again (the copy mutant) and when `AstPassthrough` is classified as unable to produce an invariant value (the opaque mutant); the structurally owned rule of section 3a mutated two ways, `AtomicI64` added to the qualifying set and the exclusion of runtime-supplied types deleted (so `AtomicI64` qualifies through its stand-in field `_opaque: int`), each turning the stage 1 atomic must-fail fixture red; the `@runtime` fact dropped from the declaration of `Rng`, which turns the stage 1 `Rng` invariant must-fail red (its stand-in bodies and empty field list would otherwise qualify it), and from `ConcurrentMap`, which turns its must-fail red; the propagation of the inferred `StructurallyOwned` bound through calls deleted, which turns the `wrap(AtomicI64::new(0))` must-fail red; the typer's unknown answer switched to admit, which turns the stage 1T `Default::default()` must-fail red; functions named as values dropped from the typer's sites, which turns the `let f = wrap` must-fail red; the trait-impl rule deleted, which turns the `dyn Store` and `X: Store` must-fails red; the interpreter's load check moved back to the lazy path that swallows failures, which turns the interpreted `wrap(AtomicI64::new(0))` must-fail red; an element-copying builtin registered with no std row (the no-row mutant), which turns the registry test red; `@dup` dropped from the `cycle` row, which turns the rustc probe and the duplication audit red; the `vec!` repeat intrinsic switched back to copying the `Value` without the `duplicate` routine, which turns the `[self; 2]` must-fail red in the interpreter and the duplication audit red; a planted print, one producer emitting `.cloned()` of an invariant value outside the helper, which turns the duplication audit red with an unattributed event; the same program proven with 1 and with 8 solver processes, cold and warm, and with completion order shuffled, gives identical elisions and notes; a memory-cap stop is reported as a delayed verdict and fails the reproducibility check; a one-byte change to a `wj-prove` source invalidates every cached fact; **proof stability:** fixtures re-run under several solver seeds and with renamed variables, and a flipped verdict fails the gate (up to 5% of SMT queries are unstable this way, Mariposa, https://www.andrew.cmu.edu/user/bparno/papers/mariposa.pdf); the default-level build-cost gate; the section 4.5 benchmark is recorded |
| 4. Verified std core | std collection and string core proven in Windjammer | every std contract is proven or listed with a reason in a ratchet file that may only shrink, started on the first day of stage 3b |
| 5. After measurement | proven facts emitted as `core::hint::assert_unchecked` assumptions (stable since Rust 1.81, https://blog.rust-lang.org/2024/09/05/Rust-1.81.0/) or unchecked access, measured against the per-check rewrites, keeping only the winner; locally checked proof certificates; coverage-guided `wj test --fuzz` for user code; `wj hole` | the section 4.5 benchmark shows the winner beyond noise; mutants as for every elision; certificates checked for every unchecked form |

**Recommendation.** Stages 0, 1 and 2 go in before beta, with the semantics of section 4.3 (decided here, with no
visible change). Stage 0 and 1 close a live divergence between the interpreter and the compiled build and three codegen
bugs, and settle the one spelling. Stage 2 is cheap and gives agents a concrete failing input on every contract, inside
the one command they already run. Stage 3a is the first major feature after beta, because it needs no solver and no
agent tokens; 3b follows. Its prototype (`wj-prove` refuting the `abs` fixture, with no elision) can start as soon as
stage 1's IR nodes land. Stage 4 follows 3b, and stage 5 waits on its measurements.

## 10. Open questions

1. **Decorators or keywords?** Recommended: decorators. They exist today, add no keywords, and agents already write them.
   The only grammar change is decorators before loops.
2. **Machine or mathematical integers in specs?** Settled: mathematical (section 2a and ADR-0050).
3. **Release default?** Recommended: `"requires"` (section 3). This is the minimum that makes elision sound for callers
   nobody verified, at `"proven"`.
4. **Which solver by default?** Recommended: Z3 first, cvc5 second, chosen by measurement on our fixtures once both are
   behind the trait.
5. **Shared proof caches?** Recommended: a verdict from another machine may shorten diagnostics, but it never removes a
   check. Removing checks needs a local proof, until proof certificates are checked locally (stage 5).
6. **Quantifiers beyond integer ranges?** Recommended: not in stage 3b. `.all` and `.any` over collections run at T0, and
   over integer ranges they are proven.
7. **Ghost code and lemmas?** Rejected for this design (section 11). Revisit only with stage 3b data on which unknowns
   are common.
8. **Must spec functions be marked `@pure`?** Recommended: no. Purity is inferred from effect and write facts, and `@pure`
   stays an optional declaration that is checked.
9. **Trait method contracts?** Recommended: contracts on a trait method bind every implementation. At T0, stage 1
   checks the trait's contracts at every call of the method, static or dynamic, in addition to the implementation's
   own. Proving that an implementation refines the trait's contract (weaker `@requires`, stronger `@ensures`) waits for
   T2, in stage 3b; until then a refinement is not checked.
10. **Diagnostic codes?** Recommended: allocated from `src/error_codes.rs` in stage 1, one code per contract kind and
    per verdict, with explain pages (ADR-0042).
11. **How does `wj-prove` ship?** Recommended: bundled with `wj` as an interpreted package, so proving needs only an
    external solver, and a missing solver degrades to T0 with a note.

## 11. Ideas considered and rejected

From the research review on this page's PR:

- **Type-constrained decoding** (PLDI 2025, https://arxiv.org/abs/2504.09246): it needs control of sampling, which hosted
  models do not give. The outline view and the hole query recover part of the benefit.
- **Refinement types in signatures, Flux or Liquid style:** a second spelling next to `@requires`. Stage 3a's inference
  gets the payoff without new syntax.
- **Ghost code, lemmas and proof blocks:** proof writing has the lowest model success (Verina proofs at 3.6% to 4.9%,
  https://arxiv.org/abs/2505.23135; Lean at 27% against Dafny at 82%, https://arxiv.org/abs/2509.22908).
- **A user `assume`, or an unchecked build mode** (Swift `-Ounchecked`, GNAT `-gnatp`): both make overflow undefined
  behavior and break goal 5.
- **Turning release overflow checks off, as Rust does:** section 4.3 and stages 3a and 5 recover most of the cost
  without changing the meaning.
- **A language model as judge of spec quality:** not deterministic, and it costs tokens on every check. Section 6.8 is
  reproducible instead.
- **Bounded model checking as a basis for elision:** bounded, so not a proof. It may serve later as a T1 counterexample
  finder.
- **Fine-tuning a prover model** (SAFE, https://arxiv.org/abs/2410.15756): revisit once the friction corpus holds enough
  Windjammer contract traces.
- **Emitting Rust's experimental contracts now** (tracking issue https://github.com/rust-lang/rust/issues/128044):
  revisit when they stabilize, so external Rust checkers could read the generated code.
- **Strict proving by default:** a strict mode switched on wholesale hurts adoption; the opt-in `"proven"` level is the
  right shape.
- **Linear types for capabilities:** ADR-0021 grants already give capability control.

## 12. Deferred

- **Per-module contract levels.** Deferred until a package needs to prove part of its own code; the package level covers
  libraries today, and a second key would be a second spelling.
- **Bit-vector encoding** of bitwise operators and shifts: deferred to stage 3b, and added only if the `byte_hash`
  kernel or a first customer needs it.
- **Order laws for user `Ord` implementations:** deferred with trait-contract refinement proofs (open question 9).
- **Coverage-guided fuzzing of user programs and the hole query:** stage 5, after beta.
