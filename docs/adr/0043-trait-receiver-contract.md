---
status: accepted
last_verified: 6a5a83f12f96
---
# ADR-0043: A trait's declared receiver is a contract; an implementation that changes `self` under `&self` is an error

- **Status:** Accepted (owner decision, 2026-11-29)
- **Date:** 2026-11-29
- **Related:** [ADR-0002](0002-local-mutability.md) (mutation is visible at the declaration; `self` and parameters stay
  inferred), [ADR-0030](0030-interpreter-rejects-what-rustc-rejects.md) (interpreter == compiled),
  [ADR-0001](0001-ownership-truth.md) (who decides ownership), W0016 (`src/linter/trait_receiver.rs`),
  `src/check/local_mut/receiver.rs`, issue #193.

## Context

A method's receiver is inferred from its body everywhere except one place. A trait method without a body has no body
to infer from, so W0016 requires the trait to write `&self` or `&mut self`, and code generation gives every
implementation the receiver the trait declares (`get_effective_self_ownership` in
`src/codegen/rust/function_self_helpers.rs`).

That left one program shape with three different answers:

```
pub trait Backend {
    fn run(&self, n: int) -> int
}

impl Backend for Gpu {
    fn run(self, n: int) -> int {
        self.calls = self.calls + 1      // changes self under the trait's &self
        n * 2
    }
}
```

`wj check` reported nothing, `wj run` applied the change (`6 calls=1`), and the compiled build failed in rustc
(E0594: cannot assign to `self.calls`, which is behind a `&` reference), surfaced as the coverage-gap code WJ0099.
Stateful adapters behind port traits (a GPU backend counting calls behind `TensorBackend`) hit this as soon as a
project has more than one implementation.

## Options

### A. Reject the implementation (chosen)
The trait's declaration is the contract. An implementation that changes `self` in a method the trait declares
`&self` is an error in `wj check`, `wj build` and `wj run`, at the change, with the trait's declaration as the second
place and the remedy spelled out: declare `&mut self` on the trait's method.

### B. Promote the trait method to `&mut self` silently
The compiler would widen the trait (and with it every other implementation and every caller) because one
implementation changes its value. A reader of the trait could no longer tell what a call does to its receiver, a
`let` binding that calls the method would need `mut` because of an implementation in another package, and a trait
in a dependency cannot be widened from the dependent at all. This is the inference-at-a-distance ADR-0002 removed
for locals.

### C. Make the interpreter and the build agree by giving the implementation interior mutability
Changes the meaning of `&self` for every reader and has no Rust form without `Cell`/`RefCell` wrapping of fields.

## Decision

Option A (owner, 2026-11-29). The rule, code `WJ0203`:

- In `impl Trait for T`, a method whose trait declaration writes `&self` must not change `self`: no assignment to
  `self`, a field or an element of it; no call of a method that changes a field or `self` (a std method declared
  `&mut self` in `std/rust_core.wji`, or a method of the program the IR solver gives `&mut self`); no lending of a
  field to a function that changes its argument. A closure in the body counts.
- An implementation that writes `&mut self` under a trait's `&self` is the same error (rustc E0053).
- The compiler never promotes the trait's receiver. The remedy is a declaration: `&mut self` on the trait's method.
- Nothing changes for methods outside trait implementations (inferred from the body, as before), for traits that
  declare `&mut self`, and for locals (ADR-0002).
- A leftover rustc E0594 in generated code is translated to `WJ0203` (`src/diagnostics/rustc_text.rs`).

What decides (declarations and solver facts, never the shape of a name): the receiver is the one the trait's source
declares, in the program or in a Windjammer source dependency; a change is what the local-mutability walk
(`src/check/local_mut/walk.rs`, the WJ0051 walk) counts as a change of a value binding, with `self` as the watched
binding. One walk and one set of facts serve both codes, so `wj check`, `wj build` and `wj run` report the same.

## Soundness evidence

Recorded with the compiler before this change (`wj 0.50.0+bc3b2abce5`) and rustc as the oracle.

### Evidence

Positives (each transpiled with the earlier compiler, then compiled by rustc; all 11 rejected):

| Change in a `&self` trait method's implementation | rustc |
|---|---|
| field assignment, compound assignment, nested field, assignment inside `if`, implementation that declares `&self` itself | E0594 |
| element assignment, `push`, `clear`, a method of the type that changes `self`, lending a field to a changing function, a change inside a loop, `push` inside a closure | E0596 |
| implementation writes `&mut self` | E0053 |
| the trait gives the method a default body and the implementation changes `self` | E0594 |

Negatives (11 of 11 accepted by rustc and quiet under the rule): reading fields and calling reading methods, a local
copy of a field that is changed, a clone of a list that is changed, a field read by a function, another value of the
same type that is changed, a local named like a field, loop variables named like fields, a closure parameter named
like a field, a copy of a nested field, and assignment and changing methods under a trait that declares `&mut self`.

Corpus sweep with the rule in place: 6007 `.wj` files checked one by one and 273 packages checked as projects (this
repository and the ecosystem packages). The only reports are the two diagnostics cases written for this rule.

## Known gaps (not judged, so never a false report)

- A trait no Windjammer source declares (std traits, traits of a Rust crate).
- A trait name declared more than once (two modules, or the program and a dependency) with receivers that disagree
  for the method: nothing is decided for implementations of that name.
- A trait that declares `&mut self` with an implementation that writes `&self`.
- A change through a value the declarations do not type (the walk judges only places whose every step is a declared
  value), and a call of another `&mut self` trait method of the same type from a `&self` method. rustc still rejects
  these in a compiled build; they surface as translated rustc errors.

## Consequences

- Programs that relied on the interpreter applying such a change stop with WJ0203 and a one-line fix in the trait.
- The compiled build no longer reports this shape as a coverage gap (WJ0099).
- The contract reads the same in every package: an adapter cannot change what its port promises.
