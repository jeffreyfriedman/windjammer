---
status: accepted
last_verified: 3406ef05bb35
---
# ADR-0002: Local mutability: inferred vs explicit

- **Status:** Accepted (2026-10-10) — explicit `let mut` (Rust-like). Rationale (owner): inferred mutability can cause surprising, unintended behavior. Ownership of references (&, &mut, owned) stays inferred; only local binding mutability is explicit. Migration: compiler diagnostic with an automatic fix (`wj fix`) that adds `mut`, then remove `auto_needs_mut`.
- **Date:** 2026-10-10
- **Implementation:** done (2026-11). Step 1: diagnostic WJ0051 (`src/check/local_mut/`) as a warning in `wj check`, `wj build` and `wj run`, with `wj fix` inserting `mut`. Step 2: the corpora declare their `mut` (this repository, windjammer-ecosystem, windjammer-ui), WJ0051 is an error, and the Rust backend's local `mut` inference (`auto_needs_mut`) is deleted; parameters, `self` and match-arm bindings stay inferred. Q-007 resolved. Downstream projects migrate with `wj fix <dir>` (docs/language-guide/explicit-mut-migration.md).
- **Related:** [language-design/ownership-inference.md](../language-design/ownership-inference.md), `src/codegen/rust/let_statement_generation.rs`, `src/codegen/rust/function_formal_parameter_generation.rs`, `src/codegen/rust/variable_analysis/mut_inference.rs`

## Context
The language design doc states that Windjammer infers borrow modes but "keeps mutability (`let mut`) explicit"
and that "the compiler does not convert `let` to `let mut`". The code does the opposite in practice:
`let_statement_generation.rs` computes `auto_needs_mut = !mutable && ... variable_needs_mut(name)` and emits
`let mut` when the body mutates the binding; `function_formal_parameter_generation.rs` does the same for
parameters (`auto_needs_mut`); `variable_analysis/mut_inference.rs` implements the inference. The grammar
(`docs/windjammer.ebnf`) still has `[ "mut" ]` on `let`, so both spellings compile. Users and docs cannot tell
which is canonical, and a mutation-through-alias bug in either direction changes program meaning.

## Options
### A. Infer local mutability; `mut` is optional and linted
Matches "the compiler does the hard work" and the 80/20 philosophy. `mut` becomes redundant; add a formatter/lint rule.
- Cons: mutation is no longer visible at the declaration; the old doc's "accidental mutation" concern applies.

### B. Explicit `let mut` required; inference removed (error instead)
Keeps a visible safety guardrail. Cons: contradicts current behaviour; breaks existing `.wj` sources that rely on inference; more user-visible Rust-isms.

### C. Hybrid (current behaviour, undocumented)
Infer silently, accept explicit `mut`. Cons: no canonical style; the two diverge when inference has bugs.

## Recommendation
Option A, with a compiler warning-level lint (`W-mut-redundant`) off by default and the formatter normalising to
"no `mut` on locals". Parameters and `self` are already inferred and stay so. Rewrite ownership-inference.md to match.

If the owner prefers the explicitness of B, the fix is a diagnostic ("`x` is mutated but not declared `mut`") instead of silent insertion; either way the doc and code must agree.

## Consequences
- ownership-inference.md, the language guide and examples change; EBNF keeps `[ "mut" ]` for compatibility.
- Tests that pin `let mut` output remain valid (explicit `mut` still honoured).
- `variable_analysis/mut_inference.rs` becomes a documented, tested contract rather than a convenience.

## Decision needed from: project owner
Choose A, B or C. This is a user-visible language decision.

## Addendum (2026-11): loop variables

> Amended by [ADR-0049](0049-for-loop-writes-and-copies.md): a loop writes the elements of a collection only as
> `for p in mut v`. `for mut p in v` over a place is WJ0208; `mut` on the variable is for loops over a value of their
> own (`for mut i in 0..n`, `for mut p in v.clone()`). The examples below show the earlier form.

Owner decision: a `for` loop variable that is assigned or changed through is declared `mut`, over a range or a
collection alike (`for mut qty in quantities { qty = qty + 1 }`, `for (id, mut qty) in items { .. }`), and WJ0051
reports it otherwise. Reason: the same as for `let`. A loop over a collection writes through to its elements, and that
write is exactly the kind of mutation that surprises a reader when nothing at the declaration says so; other languages
make it visible too (Rust's `iter_mut` and `&mut`, Swift's `inout`), and the visible `mut` avoids the footgun. The
iteration's borrow mode stays inferred: the compiler still picks `iter`, `iter_mut` or `into_iter` from the body, and
`mut` on the variable is the reader's signal that the loop writes. Between phase 2 and this addendum the check
exempted loops over collections (only loops over a range needed `for mut`); that exemption is removed.
