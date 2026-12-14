---
status: proposed
last_verified: 51953df7c
---
# ADR-0050: Contract semantics: names, spec integers, loop decorators and the contracts level

- **Status:** Proposed
- **Date:** 2026-12-10
- **Related:** [contracts and verification design](../design/contracts-and-verification.md) (the full design; this ADR
  fixes only the language rules it relies on), [ADR-0002](0002-local-mutability.md) (explicit `let mut`),
  [ADR-0021](0021-effects-and-capabilities.md) (effect facts), [ADR-0029](0029-int-at-the-surface.md) (`int` and exact
  types), [ADR-0042](0042-windjammer-owned-diagnostics.md) (diagnostics), `docs/spec/numeric.md`

## Context

`@requires`, `@ensures` and `@invariant` exist today (`src/decorator_registry.rs:44`), but their meaning is set by text
substitution in the Rust backend (`src/codegen/rust/function_wrapping_generation.rs:500`), the interpreter ignores
them, and nothing states what `result`, a bare parameter, or arithmetic inside a contract means. The design page adds
proofs and check elision, which are only sound if those meanings are fixed in the language, the same in every engine.

## Decision

1. **`result`** is a contextual name for the return value, valid only inside `@ensures` and resolved on the syntax tree.
   A parameter named `result` on a function with `@ensures`, or a binding of `result` or `old` inside a spec, is a
   compile error with a `wj fix` rename. Inside specs `old` and `result` always mean the built-ins.
2. **A bare parameter in `@ensures` is its value at exit; `old(e)` is its value at entry.** `old(e)` is a deep value
   snapshot, allowed only in `@ensures` and loop invariants, over parameters and `self`, and only for types without
   interior mutability, arena handles or closures. `old` on a value the body cannot change is a lint, not an error.
3. **Integers in specs are mathematical** (unbounded), as in SPARK's eliminated-overflow mode. Specs must be
   well-defined (indexes in range, divisors non-zero, shifts in range, callee preconditions met), with `&&`, `||` and
   `if` guarding their right sides. A spec that fails while evaluated is reported as ill-defined. Functions called
   from specs are effect-free, write-free and terminating (`@decreases` per recursive component). Their bodies keep
   program semantics (machine integers that panic on overflow) in every tier: a spec value passed to one must fit the
   parameter type, and any fault inside its body while a spec is evaluated makes that spec ill-defined. A proof uses a
   spec function only under total correctness: the absence of faults in its body under its `@requires`, and its
   termination, are proven in the same build; if either is unknown, the spec that uses it keeps its run-time check.
4. **Program integers keep their meaning.** Overflow, division by zero and `MIN / -1` panic in every build; the
   numeric spec gains a row for `MIN / -1` and for out-of-range shifts.
5. **Loop decorators.** `while`, `for` and `loop` accept `@invariant` and `@decreases` before the loop (and before its
   label). No other decorator is allowed before a statement.
6. **Function-level `@invariant` is removed**; `@ensures` replaces it. `@invariant` means a type invariant before a
   struct and a loop invariant before a loop.
7. **One setting.** `[build] contracts = "off" | "requires" | "all" | "proven"` in `wj.toml`, with `--contracts <level>`
   on `wj build` and `wj check`, governs release builds; the default is `"requires"`. The interpreter, tests, debug
   builds and `wj run --verify` check every contract. Only `"proven"` runs the prover and allows solver-based check
   elision.
8. **One contract for type invariants**, from which every write-path and entry rule of the design is derived:
   - **where it holds:** a type invariant holds for every value of the type outside the bodies of the type's own
     methods; it is not a precondition, so no function gets an entry check for it except the `pub` boundary check
     (at the entry of each `pub` function, for each parameter whose own type has an invariant);
   - **checked after every write:** after a write, every value on its access path whose type has an invariant is
     checked, innermost first and shallowly, except `self` inside its own type's methods while it is the method's
     receiver, which is checked on exit from the external entry that is running, or where the method moves it out,
     whichever comes first. A call on `self` from inside the type's own methods therefore neither checks nor assumes
     the invariant of `self` (Eiffel's rule), while `self.inner` and every other value below `self` is checked at once.
     A closure is not one of the type's methods, so a write in it to a captured `self` is checked at once. Receivers
     stay unmarked under the `edit` decision;
   - **assumed only where every way in is covered:** a proof assumes an invariant at an entry (external, or the internal
     entry used by calls on `self`) only if every way into that entry is enumerable in this build and each is checked at
     run time or carries a proven obligation, or the `pub` boundary check covers them all. In a build that can load code
     after it was built, nothing is enumerable, and by a separate, deliberate choice nothing is assumed at a checked
     entry either; below `"proven"` nothing is assumed either.

   The first clause is what the checks of the second produce, so no rule may cite it to drop a check the second
   requires: every `clone`, wherever it is called, is a constructor and is checked, and an `old(e)` snapshot is a spec
   value, not a write, so it is not.

   **Every duplicate is a `clone`.** A type with `@invariant` is never `Copy`, and neither is a type that holds one by
   ownership: the implicit `Copy` of a type whose fields are all `Copy` (SPEC-TRT-005) does not apply to it, and
   `@derive(Copy)` on it is a compile error whose `wj fix` drops `Copy` from the derive. So every value of such a type
   made from an existing one, written or inferred by the ownership analysis, goes through the type's checked `clone`,
   and the only unchecked duplicate is the `old(e)` snapshot.

   **An invariant reads only owned data.** An `@invariant` expression, and every spec function it calls, reads only
   what is reachable from `self` by ownership. A read through `Rc`, `RefCell`, `Cell`, an arena `Handle`, a static or
   a global is a compile error, because a write through another alias of that data is on no access path of `self`.

   At the `"requires"` level the only invariant check compiled into a release build is the `pub` boundary check.

## Consequences

- Release binaries stop checking `@ensures`, function-level `@decreases`, loop invariants and loop `@decreases`, and
  the type-invariant write-path checks of rule 8 by default (only the `pub` boundary check of type invariants stays),
  a behavior change listed in the design's removal table; `contracts = "all"` restores them.
- The `edit` parameter marker is not a prerequisite: rule 2 and the design's framing rule read ownership facts today
  and the marker once it lands.
- The runtime's public `contracts::old` and the duplicate helper set are deleted; the decorators are the one spelling.

## Alternatives considered

- **Machine integers in specs:** rejected; correct specs fail spuriously on large inputs, and the solver's integers are
  mathematical anyway.
- **Keeping the implicit entry snapshot for bare parameters:** rejected; it covered only whole tokens and gave a bare
  name two meanings depending on position.
- **Two settings (a verify level and a release-contract key):** rejected as a second spelling; one ladder covers both.
- **A type invariant as an implicit `@requires` of every function that takes the type:** rejected. At the default
  level it compiles an entry check into every such function, which is O(n) for a `Vec` of invariant-carrying values,
  and it makes `self.recount()` in the middle of an update fail in every debug and interpreted run.
- **Keeping `Copy` for invariant types and checking at every copy site:** rejected. A copy of a small type happens at
  every by-value pass, return and `let`, so the check would sit on each of them, almost all outside any update, and
  each copy form would need its own IR node and row. A future copy form without a row would be the same silent gap
  again. Refusing `Copy` closes the class at one chokepoint, the type's `clone`, which costs a bitwise copy plus the
  same shallow check, and only where a value is really duplicated.
