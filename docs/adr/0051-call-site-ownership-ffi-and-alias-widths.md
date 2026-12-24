---
status: proposed
last_verified: 67048d305a
---
# ADR-0051: Call-site ownership, the extern boundary and `type` alias widths

- **Status:** Proposed
- **Date:** 2026-12-24
- **Related:** [ADR-0017](0017-semantic-ir-for-all-backends.md) (the facts every backend reads),
  [ADR-0012](0012-rust-interop-boundary.md) (declared `extern` boundary), [ADR-0002](0002-local-mutability.md)
  (explicit `mut`), `docs/spec/inference.md` (OWN-*, CALL-*, MOVE-LAST-USE, NUM-*), `docs/spec/items.md`
  SPEC-ITEM-006 (`type` aliases), `docs/spec/convergence-plan.md` (C5, C7 D-OWN-STORE-ASSIGN),
  `docs/known-issues/ownership-and-width-ratchet-residue.md` sections 2 and 3

## Context

Six tests encoded expectations that no spec rule decided. They were listed as known failures, and their assertions
pulled the compiler in different directions:

| Test | What it asserted | Why no rule decided it |
|------|------------------|------------------------|
| `path_and_bytes_borrow_tests` gate-a | `WalSegment::from_bytes(&snapshot)` | `from_bytes` stores `bytes`; OWN-STORED makes the formal owned, so a borrow there needs a copy inside |
| `path_and_bytes_borrow_tests` gate-d, gate-e | `append_put` / `append_delete` borrow `key`/`value` at `WalRecord::put`/`delete` | the callee stores both; the assertion asked for borrowed formals and copies, or borrowed callers of owned formals |
| `cross_crate_dogfooding_ownership_test::dogfood_wal_ffi_snapshot_and_path_borrow_at_call_sites` | the FFI result borrows at `from_bytes` | the same question across an `extern` result, plus the borrowed path field |
| `cross_crate_dogfooding_ownership_test::dogfood_substrate_full_store_patch_part_enum_value_layout` | `apply_patch_put(&key, ..)` "after a forward-ref guard", but `apply_patch_delete(key)` owned | asymmetric: one stored formal borrowed, the other owned |
| `float_inference_field_initializer_test::test_struct_tuple_field_with_type_alias` | no `_f64` behind `type Quat = (f32, f32, f32, f32)` | the solver read declared types through aliases for formals and returns, but not for struct fields |

The underlying question in each case is who decides a formal's mode and how a call site realizes it. Today the answer
depends on the shape of the argument (a field path, a forwarded parameter, an FFI result), on whether the callee is
`extern`, and on which registry the call site consults. A test that names one realization does not settle the
question; a model has to.

## Decision

### D1: The callee's body decides its formal; the call site is a function of (formal mode, place, liveness)

1. **Body inference decides shared versus owned, and nothing else.** Mutable lending is never inferred from a
   body: it is declared with the explicit `edit` marker, on the parameter and at the call, and the same holds for a
   receiver that mutates (`&mut self` in Rust). This is ADR-0002's rule for locals carried over to parameters and
   receivers: a body edit can turn a read into a store, but it can never silently start a mutation the caller did not
   write. Until the marker lands, OWN-MUT, OWN-MUT-RECEIVER and SELF-MUT keep today's output, and each becomes
   a check that the marker is present (a missing or unexpected marker is an error, not a guess) when it lands.
   Within shared versus owned, **a formal's mode comes from the callee's own body**, by the OWN-* rules of
   `docs/spec/inference.md`:
   a read-only non-Copy formal is shared (OWN-READONLY; text as `&str`, OWN-STR-REF), a stored formal is owned
   (OWN-STORED), and a formal passed on to another call inherits that callee's formal (OWN-CALL-FORMAL, one
   fixed point over the call graph). The shape of any caller's argument never changes the formal.
2. **Storing is storing, whatever the syntax.** A parameter moved into a struct literal, an enum payload, a
   collection or a field assignment (`h.tag = n`) is owned. This decides D-OWN-STORE-ASSIGN in favor of owned:
   the field-assignment form no longer demotes to a borrow with a copy inside.
3. **A call site realizes the formal from three facts and nothing else:**
   * shared formal: the argument is lent (`&place` in Rust) for any place: a local, a field path (`&self.path`), an
     FFI result held in a local, an element. A parameter that is itself shared is passed on as it is. Never a copy.
   * owned formal: the argument moves at its last use on that path (MOVE-LAST-USE) and is copied otherwise
     (CLONE-USE-AFTER-MOVE). The arms of an `if` or a `match` are separate paths: a read in each arm can be that
     arm's last use, and a read in the condition does not prevent a move in an arm.
   * mutably lent formal: `&mut place`, only where the formal and the call both carry `edit` (D1.1) and the
     binding is declared `mut` (ADR-0002). Inference never produces this case on its own.
4. **Receivers follow the SELF-* rules.** A method that only reads `self` takes it shared (SELF-READ), also when it
   passes a field of `self` to a shared formal; it is not promoted to an owned receiver to move a field.

### D2: The extern boundary is declared, and a dependency's facts are read, never re-inferred

1. An `extern fn` has no body, so its declaration is the whole contract (ADR-0012 option A). Text formals are
   shared: the call site lends the text and the boundary bridge makes the foreign copy it needs, which is
   marshalling, not an ownership decision. Every other formal is owned unless the declaration pins `&T` or
   `&mut T`. The result is an owned value; held in a local it is an ordinary owned local (D1.3 applies).
2. A dependency crate's parameter and receiver modes are the facts its own build produced (its `metadata.json`).
   A caller reads them and never re-infers them, and a formal never depends on its callers across a crate
   boundary.
3. Within a crate there is one fixed point over the call graph, in strongly connected component order, so the result
   does not depend on file order or on which file is emitted first.

### D3: A `type` alias is a synonym in every position

`type Name = T` introduces a synonym (SPEC-ITEM-006). The numeric solver expands aliases before it reads any
declared type, nested aliases included. Every declared position reads its type through one helper,
`declared_base` in `src/ir/constraint_gen/structure.rs`: struct fields and tuple elements, enum payload
patterns, formals (in the body and at each call site), return types (of the function itself and of each call
result), `let`, `const` and `static` annotations, reads of a module constant, casts (`x as Speed`), enum
constructor arguments and the formal of an operator overload. A literal's width never depends on whether its type was spelled through an alias:
`rotation: (0.0, 0.0, 0.0, 1.0)` for a `rotation: Quat` field emits four `f32` literals.

An alias is identified by its declaration, the way every other item is. Each alias is registered under its
module-qualified path (`units::Meters`), so two modules may each declare a `Speed` of a different width. A written
path resolves in the scope it is written in, through one resolver (`src/ir/constraint_gen/type_alias.rs`) that the
solver and float inference share. That resolver uses the struct registry's path resolution
(`src/type_inference/struct_field_registry.rs`), so an alias path and a struct path name declarations the same way.
Resolution tries the current module first, then the file's `use` imports (plain, braced and glob), then the crate
root. It accepts a bare `Meters`, a qualified `units::Meters` and an anchored `crate::`, `self::` or `super::` path.
A bare name that no scope reaches resolves only when exactly one module declares it.

## The tests, flipped

Each test now asserts the decided model exactly, with no either-or alternatives:

| Test | Asserts now | On this branch |
|------|-------------|----------------|
| gate-a, renamed `path_bytes_ffi_vec_return_moved_into_stored_formal` | `from_bytes(bytes: Vec<u8>)`, `WalSegment::from_bytes(snapshot)`, no borrow or copy | passes |
| gate-d, renamed `path_bytes_segment_append_put_moves_stored_key_value` | `append_put(&self, key: Vec<u8>, value: Vec<u8>)`, `WalRecord::put(lsn, key, value)` | passes |
| gate-e, renamed `path_bytes_segment_append_delete_moves_stored_key` | `append_delete(&self, key: Vec<u8>)`, `WalRecord::delete(lsn, key)` | passes |
| `test_struct_tuple_field_with_type_alias` | exact `f32` literals for an alias field, an alias scalar field and an alias formal | passes (D3 implemented) |
| `test_type_alias_width_in_every_declared_position` (new) | exact `f32` literals behind an alias return, formal, call result, `let`, `const` and enum payload | passes (D3 implemented); a compiler built before this change emits `const RATE: Speed = 0.5_f64`, so the `const` case fails without it |
| `dogfood_wal_ffi_snapshot_and_path_borrow_at_call_sites` | the snapshot moves at its last use inside an `if` arm; `&self.path` at both readers | still fails: the liveness fact (`ir::liveness`, `borrowed_by_later_live_binding`) treats `segment`, whose initializer reads `snapshot` in the branch condition, as a possible borrower of it, so the move becomes a copy |
| `dogfood_substrate_full_store_patch_part_enum_value_layout` | `key`/`value` move in both arms of `put_value` and `apply_patch_put`; `delete_key` moves into the owned formal and lends to the read-only one | still fails: the liveness fact (`ir::liveness::last_reads`) counts only the textually last read, so a read in an earlier exclusive arm is copied |

Which assertions fail without the change: the tuple field behind an alias (`rotation`) and the `const` case.
The other positions already reached `f32` through paths that expanded aliases before this ADR, so their assertions
pin that behavior rather than test the new code. The `spin(...)` argument is one of them: a call-site argument
takes its formal's type through `emit_call_site_constraints_declared` (`src/ir/constraint_gen.rs`, the
`expand_aliases` call in its formal loop), which expanded aliases before this change.

The two remaining failures stay in `.config/known-test-failures.txt` as conformance gaps of this ADR, not as
characterization: both need the same liveness change (a read is a last use when every later read is on an exclusive
path; a binding whose type holds no reference cannot borrow what it was computed from).

## Consequences

* The call-site classifiers that look at argument shape (field path, forwarded parameter, FFI result) or consult a
  second registry are replaced by the three facts of D1.3; ADR-0017's `param_mode`, `consumed` and `last_use` are
  those facts.
* `D-OWN-STORE-ASSIGN` is decided (owned). The field-assignment shape is a divergence to fix, not an open question.
* The analyzer's extern policy (`declaration_stub_param_ownership`, the FFI branches of `function_analysis.rs`)
  becomes the stated rule of D2.1 and moves with the rest of the ownership decision into the solver (C5).
* `edit` (D1.1) applies to receivers too, which replaces ADR-0050's note that receivers stay unmarked. ADR-0050
  is still Proposed, so the two are settled together when the owner rules on either.
* Any backend realizes the same facts: a value-semantics backend ignores lending, an ownership backend spells it.
