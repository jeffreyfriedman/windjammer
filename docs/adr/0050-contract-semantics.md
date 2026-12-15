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
   snapshot, allowed only in `@ensures` and loop invariants, over parameters and `self`, and only for structurally
   owned types (rule 9). `old` on a value the body cannot change is a lint, not an error.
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
     A closure is not one of the type's methods, so a write in it to a captured `self` is checked at once, even where
     the method would restore the invariant before it returns: closures are stricter than straight-line code, by
     design. Receivers stay unmarked under the `edit` decision;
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
   and the only unchecked duplicate is the `old(e)` snapshot. In compiled code this needs nothing more: Rust can
   duplicate a value that is not `Copy` only through its `Clone` impl, which is the checked one, wherever the backend
   prints the call. The interpreter shares values, so it runs the checked `clone` at the inferred duplicate sites the
   compiler publishes, the same table the Rust backend prints its clones from, and every std builtin that duplicates
   an element (a `[x; n]` repeat, `resize`, `fill`, `repeat`, `extend_from_slice`, `to_vec`, `cloned`) copies it
   through one interpreter routine that runs the same checked `clone`. Which builtins duplicate is declared on their
   std rows, and a duplication audit over the emitted program, run in both engines, holds the two engines to the same
   checked duplicates whatever spelling the backend prints.
   Code the backend adds never constructs a value of an invariant type that the source does not construct: the
   `std::mem::take` rewrite, which calls `Default`, does not apply to a type whose `Default` builds one.

   **An invariant reads only structurally owned data.** An `@invariant` expression, and every spec function it
   calls, reads only values reachable from `self` by ownership whose types are structurally owned (rule 9). Any other
   read is a compile error that names it: a static, a global, or a value of a type outside rule 9, because a write
   through another alias of such data, or through a plain receiver as with `AtomicI64::fetch_add`, is on no access
   path of `self`.

   At the `"requires"` level the only invariant check compiled into a release build is the `pub` boundary check.
9. **Structurally owned types.** A type is structurally owned only by one of these rules, and every other type is not:
   the scalars and `string`; the std owned collections (`Vec`, `HashMap`, `HashSet`, `BTreeMap`, `VecDeque`) of
   structurally owned types; `Option`, `Result`, `Box`, tuples and fixed-size arrays of them; a struct or enum
   declared in Windjammer, not `extern` and not declared runtime-supplied, whose fields are all structurally owned,
   judged coinductively so that a recursive type such as a list qualifies; and a type parameter under the bound
   `StructurallyOwned`. So interior mutability (`Cell`, `RefCell`, atomics, `Mutex`, `RwLock`, `OnceCell`,
   `OnceLock`), shared ownership (`Rc`, `Arc`, `Weak`), closures, `dyn` objects, `extern` types and types the runtime
   supplies are not. `old` (rule 2), type invariants (rule 8) and the prover's framing all use this one rule.
   - **Runtime-supplied is declared.** A std type or function the runtime implements carries
     `@runtime(binding = "<id>")`, the binding both engines resolve; the decorator is the single source of truth, kept
     equal to the engines' bindings by a gate. It excludes the type whatever stand-in fields or bodies it has
     (`AtomicI64`'s `_opaque: int`, `Rng`'s `fn float(self) -> float { 0.0 }`), and makes its functions opaque to the
     spec checker: their effects and writes come from their declarations, never from a stand-in body. The arena
     `Arena` and `Handle` are runtime types and are excluded by this fact.
   - **Generic code takes a bound.** The analyzer infers `T: StructurallyOwned` on a type parameter that an invariant,
     a spec or an `old` reads, propagates it through calls like an auto trait, and checks it at each call site, so
     `fn wrap<U>(u: U) -> Wrapper<U>` called with an `AtomicI64` is refused at the call. A bound, not a check of each
     monomorphized instantiation, because the interpreter does not monomorphize and both engines must refuse the same
     programs from the same pass.

## Consequences

- Release binaries stop checking `@ensures`, function-level `@decreases`, loop invariants and loop `@decreases`, and
  the type-invariant write-path checks of rule 8 by default (only the `pub` boundary check of type invariants stays),
  a behavior change listed in the design's removal table; `contracts = "all"` restores them.
- The `edit` parameter marker is not a prerequisite: rule 2 and the design's framing rule read ownership facts today
  and the marker once it lands.
- The runtime's public `contracts::old` and the duplicate helper set are deleted; the decorators are the one spelling.
- **Two spec entries are amended.** SPEC-TRT-005 (`docs/spec/traits.md:107`, "Types whose fields are all `Copy` are
  `Copy` without a derive") and SPEC-ATTR-002 (`docs/spec/attributes.md:34`, "Many are also inferred when every field
  supports them") gain the exception of rule 8: a type with `@invariant`, or one that holds such a type by ownership,
  is never `Copy`, implicitly or by derive. Each gains a spec example of it (`tests/spec/traits/SPEC-TRT-005.wj`,
  `tests/spec/attributes/SPEC-ATTR-002.wj`).
- **Adding `@invariant` to an existing all-`Copy` type is a breaking change for its users,** and Windjammer reports
  every break, never rustc:
  - a `T: Copy` bound instantiated with the type is a compile error that names the invariant; it has no `wj fix`,
    because whether the bound should become `Clone` is the author's decision;
  - `@derive(Copy)` on the type is a compile error whose `wj fix` drops `Copy`;
  - copies that the program relied on become inferred clones, each checked, so a duplicate of a mid-update value now
    fails where it is taken;
  - `[x; n]` keeps compiling: the parser reads it as a `vec!` repeat (`src/parser/primary_expression_parser.rs:356-368`),
    which needs only `Clone`. If a later change prints a fixed-size array repeat, rustc's `Copy` requirement for a
    repeated value that is not a constant applies, and Windjammer must report it first; the design's stage 1 must-pass
    for `[s; 3]` holds that line.
- Every std declaration of a runtime-supplied type or function gains `@runtime`, and a gate keeps that set equal to
  the engines' runtime bindings. A generic function whose type parameter reaches an invariant, a spec or an `old`
  gains an inferred `StructurallyOwned` bound, so a caller passing a type outside rule 9 gets a compile error at its
  call.
- Existing `@invariant` expressions that read through a `Cell`, an `Rc`, an atomic, a lock or another type outside rule
  9 become compile errors that name the read.

## Alternatives considered

- **Machine integers in specs:** rejected; correct specs fail spuriously on large inputs, and the solver's integers are
  mathematical anyway.
- **Keeping the implicit entry snapshot for bare parameters:** rejected; it covered only whole tokens and gave a bare
  name two meanings depending on position.
- **Two settings (a verify level and a release-contract key):** rejected as a second spelling; one ladder covers both.
- **A type invariant as an implicit `@requires` of every function that takes the type:** rejected. At the default
  level it compiles an entry check into every such function, which is O(n) for a `Vec` of invariant-carrying values,
  and it makes `self.recount()` in the middle of an update fail in every debug and interpreted run.
- **A list of the types an invariant may not read:** rejected for the type rule of rule 9. A list misses whatever it
  does not name (atomics and locks were missed once), while a positive, closed definition refuses every type it does
  not admit, including types added to the runtime later.
- **Deciding "runtime-supplied" by shape (no method bodies, or a stand-in field):** rejected. Our std gives runtime
  types stand-in bodies (`Rng`, `TcpStream`, the `std::sync` functions), so a shape rule admits them; a declared fact
  with a gate against the engines' bindings does not.
- **Checking every monomorphized instantiation of a generic type:** rejected. The interpreter never monomorphizes, so
  the check would exist in one engine only, or become a run-time check in the other.
- **A text gate over the backend's `.clone()` prints:** rejected. The backend duplicates in many spellings and Rust
  duplicates inside std code; the duplication audit observes the checked clones of the emitted program instead.
- **Expression-level IR ([ADR-0017](0017-semantic-ir-for-all-backends.md)) as the interpreter's source of duplicate
  sites, made a prerequisite of stage 1:** rejected. ADR-0017 is Proposed and unscheduled, and lowering bodies would
  not by itself stop a backend from printing a clone outside the IR. The published table is one producer and one
  carrier read by both engines, the pattern the interpreter already uses for parameter passing and integer widths, and
  it becomes an attribute of the IR's duplicate nodes when bodies are lowered. The IR remains a prerequisite of T2
  assumptions of type invariants only (the design's stage 3b coverage fixture).
- **Treating a construction the backend introduces (`mem::take` calling `Default`) as not a write:** rejected. The check
  lives in the type's `Default`, so an exemption would need a second, unchecked constructor beside it.
- **Keeping `Copy` for invariant types and checking at every copy site:** rejected. A copy of a small type happens at
  every by-value pass, return and `let`, so the check would sit on each of them, almost all outside any update, and
  each copy form would need its own IR node and row. A future copy form without a row would be the same silent gap
  again. Refusing `Copy` closes the class at one chokepoint, the type's `clone`, which costs a bitwise copy plus the
  same shallow check, and only where a value is really duplicated.
