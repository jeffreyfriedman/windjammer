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
8. **A type invariant is not a precondition.** It holds for every value of the type outside the bodies of the type's
   own methods, and is checked after every write path, shallowly: each check evaluates the invariant of the values on
   the write's access path, never a walk over every value reachable by ownership. At the `"requires"` level the only
   invariant check compiled into a release build is the `pub` boundary check: at the entry of each `pub` function, for
   each parameter whose own type has an invariant. A proof assumes an invariant at a function's entry only when every
   way into the function establishes it (the boundary check, or a proven obligation at each call site), and never at
   any level below `"proven"`.
9. **A call on `self` from inside the type's own methods neither checks nor assumes the invariant** (Eiffel's rule): no
   check at its entry or exit, and the caller learns nothing about the invariant when it returns. Every other call to a
   method of the type checks the invariant on exit. Receivers stay unmarked under the `edit` decision; a field passed
   as `edit self.used` follows the call-site marker like any other place.

## Consequences

- Release binaries stop checking `@ensures` and loop contracts by default, a behavior change listed in the design's
  removal table; `contracts = "all"` restores it.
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
