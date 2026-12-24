---
status: proposal
last_verified: 64f766f27
---
# Ownership assessment: field-moving receivers and unused list formals

> **Proposal: not implemented.** This page evaluates two ownership-inference rules on their merits and recommends one rule for each. The declared `mut self` receiver it proposes is rejected today (a WJ0011 syntax error); the unused-formal change removes code that ships today and depends on the `@runtime` marker the contracts design plans. Nothing here is current behavior until the owner accepts it and the compiler changes land.

Related: [inference spec](../spec/inference.md) (SELF-READ, SELF-MUT, SELF-CONSUME, SELF-GETTER, OWN-MUT-PARAM-COPY,
OWN-CALL-FORMAL, CLONE-USE-AFTER-MOVE), [convergence burndown](../spec/convergence-burndown.md) (the receiver
benchmark, lines 88-150), [ADR-0002](../adr/0002-local-mutability.md) (explicit `mut`), ADR-0051 (proposed in
#391: call-site ownership and the extern boundary), [ratchet residue](../known-issues/ownership-and-width-ratchet-residue.md)
section 4 (registries that disagree at call sites).

The existing spec and the existing tests were treated as inputs, not as verdicts. Each question lists the options,
scores them on the same criteria, and ends with a rule stated so that a reviewer can tell from the source alone what
the compiler will emit.

## Criteria

| Criterion | Question asked |
|---|---|
| Idiomatic | Is the generated Rust what a careful Rust author would write? |
| Cost | Clones in the generated program, at the callee and at every call site, including the worst caller |
| Consistent | Does it follow from the rules the model already has (read-only is shared, a `mut` formal is owned, the call site realizes the formal) without a special case? |
| Unsurprising | Can a Windjammer reader predict the result from the declaration, and can a Rust reader of the generated library use it without surprises? |
| Stable | Does a body edit that keeps the intent keep the signature? |
| Declared | Is the decision made from declarations and the body's own uses, with no name, file order or caller shape involved? |

Scores: `++` strong, `+` good, `0` neutral, `-` weak, `--` fails.

## Question A: the receiver of a method that moves a field out of `self`

### The facts that decide it

1. **Windjammer has value semantics; the owned receiver is an optimization.** A caller's object is never changed by
   a method that only reads it, and the interpreter keeps every write a method makes to `self`. An owned Rust
   receiver is therefore only correct when the caller's object is not used afterward, or when the caller pays for a
   copy of the whole object first (CLONE-USE-AFTER-MOVE). That is a fact about the caller, not the callee.
2. **Neither choice dominates when only some fields move.** With `&self` the callee copies the moved fields. With an
   owned `self`, a caller at its last use pays nothing, and a caller that keeps the object pays a copy of the whole
   object, which is at least as large as the moved fields and larger when some fields are not moved. A caller that
   holds the object through a borrow (a field of a borrowed `self`, an element, a shared parameter) always pays the
   whole copy. The cheaper choice depends on callers, so a callee-local rule guesses.
3. **The owned choice ripples.** Once a method consumes its receiver, OWN-CALL-FORMAL makes every parameter it is
   called on owned, and so on up the call graph, until it reaches a place that holds a borrow and must copy the whole
   object. `store_threaded` in the test list is exactly this ripple: `Store::add` consuming makes `apply(store: Store)`
   owned.
4. **Returning `self` whole is different.** When the whole value is the result (SELF-CONSUME), a caller that keeps the
   object copies exactly what the callee would have copied, and a caller at its last use copies nothing. Owned weakly
   dominates there, so inferring it is sound.
5. **A non-cloneable field has no choice.** Moving a channel end, lock guard, file or trait object out of `self`
   needs an owned receiver because no copy exists. The analyzer already decides this from the field's declared type
   (`non_copy_field_move_forces_owned_self` in `src/analyzer/self_return_and_consumption.rs`). It is
   declaration-decided and should stay; the spec should name it.
6. **The benchmarked failure was a call site, not the callee.** The measured rule made `list_logs` in the proxy app
   (`fn list_logs(self) -> HttpReply { let entries = self.logs ... }`) take `self`, and a caller inside a `&mut self`
   method, `apply_security(self.list_logs())`, stopped compiling (rustc E0507: cannot move out of a borrow). The only
   correct repair is `self.clone().list_logs()`, a copy of the whole `ProxyApp` (config, logs and rate buckets) where
   SELF-GETTER copies only `logs`. The rule cut clones by about one percent over the corpora (the burndown table)
   and broke one app; the gain was small because most field-moving methods have callers that keep the object.
7. **The intent is invisible in the body.** `fn copy(self) -> Palette { Palette { n: self.n, tags: self.tags } }`
   and `fn with_tags(self, t) -> Palette { Palette { n: self.n, tags: t } }` have the same shape: a value of the
   receiver's type built from its fields. The first means "give me a copy and keep the original" (the
   `copy_into_new` and `nested_snapshot` tests); the second is a wither whose caller normally rebinds. No body or
   signature rule can tell them apart without reading the name, which the heuristic rule forbids.

### Options

- **A1, SELF-GETTER (the spec today; ADR-0051 D1.4).** A receiver that moves a cloneable field is `&self`, or
  `&mut self` when the method writes `self`; the moved field is copied in the callee.
- **A2, owned when `self` is dead after its last field move.** The benchmarked rule. Rejected by measurement.
- **A3, call-site gated.** Owned only when every caller in the compilation owns its receiver at a last use. Makes
  the formal depend on callers, which ADR-0051 D1.1 and D2.2 rule out (a library's signature would change when an
  unrelated caller is added, and callers in other crates are unknown).
- **A4, shape rule.** Owned when the method returns the receiver's type (or a value built from the moved fields)
  and never writes `self`. Decides `copy` and `snapshot` as consuming against their intent (fact 7), does not
  cover `Store::add` (returns a tuple) or `build` (returns a list of passes), and flips the signature when a body
  edit adds a read of one more field after the move.
- **A5, A1 plus a declared owned receiver.** Undeclared `self` follows A1 (with SELF-CONSUME and the non-cloneable
  case as today). An author who means "this method takes the object" writes `mut self`, exactly as a parameter
  written `mut s: S` is owned today (OWN-MUT-PARAM-COPY): the callee owns its copy, moves fields freely and may
  write it, and the caller moves at its last use and copies otherwise.

| Option | Idiomatic | Cost | Consistent | Unsurprising | Stable | Declared | Notes |
|---|---|---|---|---|---|---|---|
| A1 | `+` (`&self` getters are idiomatic; withers copy) | `+` (never worse than the moved fields) | `++` (ADR-0051 D1.4) | `++` | `++` | `++` | Withers and builders copy fields a Rust author would move |
| A2 | `0` | `-` (one percent saved, one app broken, the repair copies more) | `-` (callee guesses a caller fact) | `-` | `-` | `0` | Measured and rejected |
| A3 | `+` | `+` | `--` (formal depends on callers) | `-` | `--` | `-` | Breaks library signature stability |
| A4 | `0` (`copy(self)` consumes) | `0` (moves the copy to the call site) | `-` | `-` | `-` | `-` | A body-shape heuristic dressed as a declaration rule |
| A5 | `++` (`fn with_x(mut self, ..) -> Self` is the Rust builder idiom) | `++` (A1's bound, plus zero copies where the author asks) | `++` (`mut` already means "owned copy" for parameters) | `++` | `++` | `++` | Lifts the `mut self` rejection, an owner-level language change |

### Recommendation for A: A5, adopted in two steps

Step 1 (no language change): keep SELF-GETTER and flip the tests that ask for an inferred owned receiver.

Step 2 (owner decision, a short ADR or an amendment to ADR-0051 D1.4): allow `mut self` as the declared owned
receiver, and retire its rejection.

**Rule statement.**

- **SELF-GETTER (unchanged).** An undeclared `self` that moves a cloneable non-Copy field out takes `&self`, or
  `&mut self` when the method writes `self` (SELF-MUT); the moved value is copied in the callee. Inference never
  makes a receiver owned to move a field.
- **SELF-CONSUME (unchanged).** An undeclared `self` returned whole, or moved whole into a store, is owned.
- **SELF-MOVE-UNCLONABLE (written down, already implemented).** An undeclared `self` that moves a field whose
  declared type has no copy (a channel end, lock guard, file, trait object) is owned.
- **SELF-DECLARED-OWNED (new).** A receiver declared `mut self` is owned. The callee owns its copy: it moves fields
  without copying and may write them; the writes are not visible to the caller (OWN-MUT-PARAM-COPY, SPEC-OWN-008).
  Rust spelling: `mut self` when the body writes `self`, `self` otherwise. Call sites follow D1.3 of ADR-0051 for an
  owned formal: move at the last use, copy otherwise; a call through a borrowed place (`self.m()` inside a `&self`
  or `&mut self` method, `self.a.b.m()`, an element) copies that place first. The interpreter passes a copy.
- **SELF-OWNED-DEAD-WRITE (new, error).** A write to a `mut self` receiver whose value never leaves the method (it
  is not returned, stored or passed to an owned formal) is an error: `fn add(mut self, x) { self.items.push(x) }`
  would otherwise drop the push for every caller. The message offers both fixes: return the value, or declare the
  receiver as the caller's object (`edit self` once ADR-0051's marker lands; until then, plain `self`, which SELF-MUT
  makes `&mut self`).
- **What `mut` on a formal means.** On a parameter or receiver, `mut` means "the callee owns a copy", written or not:
  `fn with_tags(mut self, t) -> Palette { Palette { n: self.n, tags: t } }` never writes `self` and is still
  correct. ADR-0002's sense, "this binding is visibly changed", applies to locals and loop variables only, so no
  redundant-`mut` lint may flag a `mut` formal.
- When ADR-0051's `edit` marker lands, the receiver vocabulary matches the parameter one: `self` (inferred shared,
  or owned by SELF-CONSUME and SELF-MOVE-UNCLONABLE), `mut self` (owned copy), `edit self` (the caller's object).
  A method that writes an undeclared `self` then needs one of the two markers, which also removes the silent `mut`
  that SELF-CONSUME inserts today (D-MUT-LOCAL).

Why `mut self` and not a new keyword: the parameter form already exists with exactly this meaning, so the receiver
form is the same rule applied to one more formal. The parser rejects it today only because the receiver was assumed to be
fully inferred; that assumption is what produces the hidden copies in withers and the inferred-consumption debate.

### Tests that change expectations

| Test | Today it asserts | Under the recommendation |
|---|---|---|
| `self_consuming_ownership_test::test_method_moving_non_copy_field_mid_body` | `build(self)` owned | Step 1: `build(&self)` with field copies. Step 2: the source declares `mut self`; asserts owned and no copies |
| `bug_module_file_owned_self_wither_must_move_fields_test` (both) | wither takes `self`, moves fields | Same split as above: undeclared copies, `mut self` moves |
| `library_multipass_ownership_codegen_test::test_builder_mutate_then_move_fields_uses_owned_self` | owned `self` after a `push` | Step 1: `&mut self` plus field copies (the caller sees the push). Step 2: `mut self` source; owned, the push is local |
| `ecosystem_findings_handoff_test::store_threaded_through_adapter_functions_stays_owned` | `apply(store: Store, ..)` owned | Step 1: `apply` shared. Step 2: `Store::add`, `into_items`, `merge_from` declare `mut self`; `apply` owned by OWN-CALL-FORMAL |
| `bug_module_file_ctor_must_move_self_field_test` (both) | no `self.scene.clone()`, not `&mut self` | Flip: `&mut self` and `self.scene.clone()`. The method writes `self.grid` after the move and returns nothing, so an owned receiver would discard the write for every caller |
| `bug_module_file_owned_copy_into_new_must_not_borrow_test` | `new(palette: MaterialPalette)` owned | Flip: `copy(&self)` copies `tags`; `new` reads its palette, so it is shared |
| `library_multipass_ownership_codegen_test::test_nested_self_field_snapshot_clones_before_owned_call` | `self.scene_editor.scene.clone().snapshot()` | Flip: `self.scene_editor.scene.snapshot()`, the copy is inside `snapshot(&self)`; the copy count is unchanged |

All nine leave the known-failure list in step 1. In step 2 the five owned-intent tests gain a `mut self` source and
keep their owned assertion; each also gets an undeclared sibling asserting the SELF-GETTER output, so both halves of
the rule are pinned. Add one negative test: `mut self` on a method called through a borrowed `self` emits
`self.clone().m()` and compiles. Add a must-fail fixture for SELF-OWNED-DEAD-WRITE, and one paired fixture that
prints the same output in the interpreter and the compiled program: a `mut self` method that writes `self` and
returns it, called by a caller that then reads its original object (unchanged in both engines).

### Compiler changes

- Step 1: none to inference; SELF-GETTER is today's output (the burndown records that every current output compiles).
  Update `docs/spec/inference.md` to state SELF-MOVE-UNCLONABLE and mark the receiver conflict decided.
- Step 2:
  - `src/parser/function_parser.rs`: the `mut self` arm stops emitting its WJ0011 error and records an owned,
    mutable receiver; delete the fix that removes `mut` (WJ0011 itself stays the generic syntax-error code).
  - The solver seeds a declared owned receiver as a fixed `Owned` (a pin, like OWN-PIN-REF), so no later pass can
    demote it.
  - The Rust backend copies a borrowed receiver place before calling an owned-receiver method (`self.clone().m()`);
    this is the CLONE-BORROWED-TO-OWNED rule applied to the receiver and is the gap that produced E0507 in the
    benchmark.
  - The interpreter copies the receiver for a `mut self` call, as SPEC-OWN-008 requires for a `mut` parameter.
  - The checker reports SELF-OWNED-DEAD-WRITE from the IR's write set and the receiver's uses (returned, stored,
    passed to an owned formal); it needs no new fact beyond those the solver already has.

### Effect on the benchmarked app

Step 1 is the benchmark's "rule off" column: the proxy app compiles, and `list_logs` stays `&self` with a copy of
`logs`. Step 2 changes nothing unless an author writes `mut self`; if someone does write it on `list_logs`, the call
inside the `&mut self` method compiles as `self.clone().list_logs()`, which is the visible price of that declaration.
The better fix for `list_logs` is neither: `let entries = self.logs` only feeds a read (`json.to_string`), so a
read-only alias rule would emit `&self.logs` and copy nothing. That is a separate improvement to the `let` alias rule.
The savings the benchmark found in withers and builders become available by declaration, on exactly the methods whose
author intends consumption.

## Question B: unused `Vec` formals

### The facts that decide it

1. **The rule is a special case of one type, decided in five places.** `src/analyzer/parameter_analysis.rs` lines
   506-521 keep a `Vec` formal owned when the body never uses it, or only discards it (`let _ = data`). Every other
   non-Copy type with the same body is shared. The Rust backend re-decides a narrower fact, discard-only formals, as
   `vec_discard_only_keeps_owned`, in four more places: `function_formal_parameter_generation.rs` (the predicate
   `param_is_vec_discard_only_stub`, and a "last-line defense" that rewrites an already chosen `&Vec<..>` back to
   owned), `function_formal_parameter_generation/early_formals.rs`, `function_formal_parameter_generation/demotion.rs`
   (lines 216 and 232) and `function_generation_prepare/borrow_promotion_passes.rs`. The analyzer and the backend do
   not even decide the same fact (never used versus only discarded). That is the registry disagreement that section 4
   of the ratchet residue names as the root cause of the remaining call-site failures.
2. **The bug it fixed was a runtime contract, not an inference question.** The motivating case is `std/db.wj`, whose
   `query` and `execute` stand for Rust runtime methods that take `Vec<String>` and carry a placeholder body
   (`Err("not implemented")`). Inferring from a placeholder body is wrong for any type: the contract is the runtime's.
   ADR-0051 D2.1 states the declared rule for `extern fn` (text shared, every other formal owned unless pinned). It
   does not cover std declarations with stand-in bodies, and the AST cannot tell "no body" from "empty body": the
   parser turns `fn f(..);`, a missing body and `fn f(..) {}` into the same empty statement list
   (`src/parser/function_parser.rs` lines 45-56). So the boundary must be keyed on a declaration marker, not on the
   presence of a body.
3. **Owned-when-unused does not give signature stability.** A stub that later gains a read flips owned to shared; a
   stub that later stores flips shared to owned. Either default flips on one of the two edits. Stability of a public
   signature is what a pin (OWN-PIN-REF) and a dependency's published facts (ADR-0051 D2.2) are for; within a crate
   the one fixed point regenerates every caller.
4. **Owned-when-unused costs callers.** A caller that uses the list after the call copies it
   (`hash_files(files.clone())` in `test_static_self_method_borrows_vec_param_not_clone`) to satisfy a formal the
   callee never reads.
5. **Unused is the bottom of read-only.** OWN-CALL-FORMAL's fixed point starts from shared and only rises; an unused
   formal adds no requirement, so it is shared. Any other answer is a seed the solver did not derive.

### Options

- **B1, keep the rule.** Unused or discard-only `Vec` formals are owned.
- **B2, D1.1 uniform.** An unused formal of a function with a body is shared, for every type.
- **B3, B2 plus a declared runtime boundary.** B2 for every function, except that `extern fn` declarations and
  std declarations marked `@runtime` (the marker the contracts design already plans for runtime-supplied items) take
  their formals from the declaration, as ADR-0051 D2.1 does for `extern fn`. Stand-in bodies stay.

| Option | Idiomatic | Cost | Consistent | Unsurprising | Stable | Declared | Notes |
|---|---|---|---|---|---|---|---|
| B1 | `-` (owned unused `Vec` is a clippy `needless_pass_by_value`) | `-` (callers copy) | `--` (one type, five sites) | `-` | `0` (flips on a read) | `-` | Fixes the stub bug by accident |
| B2 | `++` | `++` | `++` | `+` | `0` (flips on a store) | `+` | Brings the stub bug back unless the stubs change |
| B3 | `++` | `++` | `++` (D1.1 plus D2.1) | `++` | `+` (boundaries fixed by declaration) | `++` | Recommended |

### Recommendation for B: B3

**Rule statement.**

- **OWN-UNUSED.** A formal of a function with a body that the body never reads (including a formal only discarded
  by `let _ = x`) is shared, whatever its type. It is the degenerate case of OWN-READONLY.
- **OWN-DECLARED-BOUNDARY (amends ADR-0051 D2.1).** A formal of an `extern fn`, or of a function or method marked
  `@runtime` (directly or through its type), takes its mode from the declaration alone: text shared, every other
  type owned, unless it pins `&T` or `&mut T`. Its body, if any, is a stand-in that never speaks for the runtime. The
  rule is keyed on the marker, never on whether a body is present.
- **Scope.** Trait declarations are not boundaries: an undeclared trait formal keeps the join of the impls the
  compilation sees (the trait-receiver rule in the convergence burndown), so non-text trait formals do not all become
  owned. A bodyless free function or method with neither `extern` nor `@runtime` is decided by OWN-UNUSED like any
  other; whether such a declaration should be an error is outside this page.
- **One marker.** This is the `@runtime(native = .., rust = ..)` decorator of
  [contracts and verification](contracts-and-verification.md) section on runtime-supplied declarations (owned by
  ADR-0050): the same marker that makes a declaration opaque to the spec checker also fixes its formals. No second
  marker, and no stripping of bodies.
- A list literal passed to a shared formal is lent (`&vec![..]`, or `&[..]` for a slice formal); that is correct
  Rust and not a reason to change the formal.
- Follow-up in the same spirit: OWN-PUB-TEXT-UNUSED and OWN-TEXT-API-UNUSED make unused `string` formals owned
  for the same cross-file ordering reason. ADR-0051 D2.3 (one fixed point in call-graph order) removes that reason,
  and both should fold into OWN-UNUSED.

### Tests that change expectations

| Test | Under the recommendation |
|---|---|
| `library_multipass_ownership_codegen_test::test_static_self_method_borrows_vec_param_not_clone` | Keeps its assertion (`Self::hash_files(&files)`, no copy) and passes once the special case is gone |
| `library_multipass_ownership_codegen_test::test_match_borrow_break_ref_binding_clones_non_copy_in_tuple`, `test_match_borrow_break_self_index_clone_yields_owned_enum_bindings` | Their formals (`clips: Vec<AnimationClip>` forwarded only to the same method) are shared by the fixed point; re-derive the asserted match shapes from the single registry after the change, and keep only the assertions that D1 decides |
| `bug_module_file_feed_unified_owned_startup_must_not_borrow_test::module_file_owned_startup_must_not_receive_ref_args` | `startup` (read by `.len()` only) and `state` (a Copy field read) are shared; the call lends both (`on_startup(&state, &encode_startup(..))`). Rewrite the conditional assertion to assert that exactly, and drop the `state.clone()` the fixture passes |
| `bug_module_file_readonly_vec_formal_must_not_clone_field_test::module_file_readonly_vec_formal_must_not_clone_field` | `contains_name(metas: &Vec<Meta>, ..)` is lent `&pb.metas`; the assertion stands. `let mut pb = self` is a whole-`self` alias, so `has_wh` reads `self` through it and should take `&self`; that is the same alias rule as `list_logs` in Question A |

Add one test for OWN-DECLARED-BOUNDARY: an `@runtime` declaration with a stand-in body and a `Vec<string>` formal,
called with a list literal, emits an owned formal and a moved `vec![..]` with no `&`.

### Compiler changes

- Delete the `Vec` branch at `src/analyzer/parameter_analysis.rs` lines 506-521 and
  `param_only_used_in_discarding_lets`.
- Delete `param_is_vec_discard_only_stub` and the `vec_discard_only_keeps_owned` fact with all four backend
  consumers: the last-line defense in `src/codegen/rust/function_formal_parameter_generation.rs`,
  `function_formal_parameter_generation/early_formals.rs`, `function_formal_parameter_generation/demotion.rs`
  (lines 216 and 232) and `function_generation_prepare/borrow_promotion_passes.rs`. Five sites in total, so no pass
  can re-decide the fact; the heuristic surface shrinks by one rule.
- Read `@runtime` (registered in `src/decorator_registry.rs`, as the contracts design plans) in the solver's seed:
  an `@runtime` or `extern` formal is a fixed mode, like a pin.
- In the same PR as the deletion, mark every std declaration below `@runtime`. These are the placeholder bodies
  with an unused list formal at 64f766f27 (each is owned today by the deleted rule and would flip to `&Vec` against
  the runtime without the marker):

| File | Declarations (line) |
|---|---|
| `std/cap.wj` | `only` (64, 124, 134), `run` (138) |
| `std/compute/mod.wj` | `parallel` (9), `map_reduce` (40) |
| `std/crypto.wj` | `base64_encode_bytes` (18), `sha256_bytes` (64), `sha1_bytes` (74), `sha512_bytes` (86), `hmac_sha256_bytes` (100) |
| `std/db.wj` | `query` (19), `execute` (24) |
| `std/encoding/mod.wj` | `base64_encode` (13), `hex_encode` (45), `utf8_decode` (78), `form_stringify` (120) |
| `std/fs.wj` | `write_bytes` (29), `append_bytes` (41) |
| `std/net/mod.wj` | `write_all` (279), `send_to` (350) |
| `std/process/mod.wj` | `execute` (9), `spawn` (14) |
| `std/random.wj` | `choice` (52), `sample` (57) |
| `std/storage/mod.wj` | `set_bytes` (94) |
| `std/strings.wj` | `join` (46), `from_chars` (56) |
| `std/subprocess.wj` | `spawn` (20) |

  Classified and left alone: `std/process.wj` `run_with_args` (29) passes `args` to the runtime call in a real
  body, and `std/http.wj` `binary` (524) stores `data`, so OWN-STORED makes both owned without any marker.
  The list comes from a scan of `std/**/*.wj` for functions whose list formal is unread outside `let _ =`; the
  scan is a one-time aid for the migration, not a rule.
- **Gate.** A test compiles every `@runtime` std declaration and fails if any non-text formal without a `&` pin is
  emitted as a reference (`&Vec<..>`). The contracts design's set-equality gate (every runtime-implemented item
  carries `@runtime`, per engine) keeps the marked set complete, so a new stub cannot slip back to inference.
  Mutation check: remove the marker from one declaration and the first gate goes red.
- The engine's discard-only component storage stubs either gain a real body or are marked like the std ones.

## What this requires of ADR-0051 (#391), and the order

#391 lands first. Each part below says whether it needs an amendment; amendments land in or after #391, together
with ADR-0050, which owns `@runtime`.

| Part | Amendment | Text |
|---|---|---|
| Question A, step 1 (SELF-GETTER, test flips) | None | D1.4 already says a receiver is never made owned to move a field |
| Question A, step 2 (`mut self`) | D1.4 | "A receiver declared `mut self` is owned (OWN-MUT-PARAM-COPY applied to `self`). On any formal, `mut` means an owned copy, written or not; a write to a `mut self` receiver whose value never leaves the method is an error." |
| Question B (OWN-UNUSED, OWN-DECLARED-BOUNDARY) | D2.1 | Extend D2.1 from `extern fn` to declarations marked `@runtime`, keyed on the marker and not on a body; trait declarations keep the join-of-impls rule |

Question B's OWN-UNUSED half is D1.1 as written (an unused formal is the bottom of read-only) and needs no text of
its own.

## Not covered here

- The `let` alias rule (`let entries = self.logs` feeding only reads should lend, not copy) is named in both
  questions as the better fix for two shapes; it is a separate change to the `let` rules.
- Clone sizes: the benchmark counted `.clone()` calls, not bytes copied. A byte-weighted measure would sharpen the
  cost column but cannot change the dominance argument in Question A, fact 2.
