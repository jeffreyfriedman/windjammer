---
status: current
last_verified: 67048d305a
---
# Semantic facts in the interpreter: acceptance criteria and gap list

[ADR-0017](../adr/0017-semantic-ir-for-all-backends.md) is accepted as a contract: every backend reads one set of
semantic facts (`param_mode`, `receiver_mode`, `mutated`, `escapes`, `lent_mut`, `consumed`, `last_use`,
`needs_copy`, `width`, `conversions`) and decides nothing on its own. This page states when the implementation
meets that contract for the interpreter, lists every fact the interpreter still derives itself, and relates the list
to the typed IR series ("Typed IR 1/4" to "4/4", PRs #329, #333, #335 and #336).

## Acceptance criteria

The interpreter, the tree walker and the resolved engine alike, conforms to ADR-0017 when all of these hold:

1. **One source.** Every decision about a parameter's or receiver's mode, a binding's mutation, a move, a copy, boxing
   or a numeric width is read from the semantic IR (`src/ir`). No decision comes from method-name lists, from the
   `Debug` text of AST nodes, or from parsing emitted Rust.
2. **No codegen in the interpreter.** `src/interpreter/compiled_facts.rs` no longer runs the Rust backend, and the
   exception in `src/interpreter/MODULE.md` that lets it import `codegen` and `analyzer` is removed. Gate:
   `tests/architecture.rs`, with `codegen` and `analyzer` taken out of the interpreter's `allowed_imports` in
   `docs/MODULE_MAP.toml`.
3. **Computed once.** The facts are computed once per program and cached by content, and the interpreter gets no
   slower. Gate: `scripts/wj/interp_bench.wj` against `bench/interp/baseline.json`, which fails any benchmark whose
   speedup falls more than 15% below its recorded value, run at every step.
4. **Same meaning.** No new divergence at any step. Gates: `tests/interpreter_differential_test.rs` (`wj run`
   against the compiled program) and `tests/backend_conformance_test.rs`.
5. **Refuse, never guess.** A program the facts do not describe is refused with a diagnostic (ADR-0017, "What each
   backend may and must do"); the interpreter does not fall back to a local decision.
6. **Types too.** The `type` fact comes from the typed IR once the series below lands, and the interpreter reads it.

## Gap list, ranked by what each unblocks

Line numbers are as of the `last_verified` commit above.

| Rank | Gap (fact) | Where the interpreter decides today | IR producer today | What closing it unblocks |
|------|------------|-------------------------------------|-------------------|--------------------------|
| 1 | `param_mode`, `receiver_mode`, `lent_mut` | `src/interpreter/analysis.rs:46` (`solve`, its own fixed point), `:97` (`analyze`), `:120` (receiver: scan plus a "returns `Self`" rule), method-name lists at `:127`, `is_mutating_name` (`src/interpreter/builtins/mod.rs:256`); and from emitted Rust: `src/interpreter/compiled_facts.rs:189` (`compute`), `:475` (`compiled_mut_ref`). Consumers: `src/interpreter/call.rs:358` (`eval_args`), the resolved engine's call and method lowering, and the JIT gates | `src/ir/pipeline.rs:245` (solver results written back to parameters), `src/ir/node.rs:388` (implicit receiver) | deletes the in-process codegen run (criterion 2), one mode for the walker, the resolved engine and the JIT; the owned-`self` question of SELF-GETTER reads the same fact |
| 2 | `consumed` per site, `last_use` | `src/interpreter/moves.rs:190` (`prepare_arg_moves`, owned-by-rule), moves recorded by `note_move`; drop timing by reachability (`src/interpreter/heap.rs:91`); the resolved engine refuses programs with `impl Drop` (`src/interpreter/resolved/mod.rs:92`) | `IrFunction::last_uses` (`src/ir/node.rs:426`), unused; no per-site `consumed` producer | `Drop` programs in the resolved engine; deterministic drop points equal to the compiled program's |
| 3 | `last_use` quality (ADR-0051) | the liveness fact counts only the textually last read (a read in an earlier exclusive `if` arm is copied) and treats a binding whose initializer reads a value as its possible borrower | `src/ir/liveness.rs` (`last_reads`, `borrowed_by_later_live_binding`) | the two remaining ADR-0051 dogfood tests; fewer copies on every backend |
| 4 | `width` | literals only, through `src/interpreter/compiled_facts.rs:249` (`solve_literal_widths`, gated by text heuristics after it); every other width is unified at run time in the interpreter's integer and coercion code | the solver's width maps on `IrFunction` (use widths, local widths, index sources, conversions), unused by the interpreter | correct overflow and `usize` behavior without run-time unification; faster arithmetic |
| 5 | `escapes`, `lent_mut` (boxing in the resolved engine) | `need_box` (`src/interpreter/resolved/compile.rs:144`) fed by `Debug`-text scans (`src/interpreter/resolved/island.rs:34`), an always-boxed receiver (`src/interpreter/resolved/method.rs:73`), and a fixed point (`src/interpreter/resolved/compile.rs:240`) | `mutated_locals` (`src/ir/node.rs:411`), `captures` (`src/ir/liveness.rs:635`); no `escapes` producer | fewer boxed slots, so faster resolved code |
| 6 | closure capture mode | `by_value` from `Debug`-text substrings (`src/interpreter/resolved/closure.rs:100`); the walker captures by reference | none per capture (`escapes`, per-capture `mutated` missing) | closures that behave like the compiled program's (`move` versus lent) |
| 7 | `needs_copy` | run-time copy-on-write (`Rc::make_mut`) and `with_copies` from `Debug` text (`src/interpreter/resolved/island.rs:44`) | `clone_sites` (`src/ir/pipeline.rs:381`), element reads and field copy sites (`src/ir/node.rs:436`), unused | copies only where a fact says so |
| 8 | `wj check` moves | generates Rust, then reads moves back from it (`src/check/moves.rs:55`; `src/check/borrow_moves.rs:68` scans emitted text) | the same `consumed`/`last_use` facts as rank 2 | `wj check` without a Rust round trip |

### Done when

Each rank closes on a check that fails today:

1. `src/interpreter/analysis.rs` no longer computes a mode, `is_mutating_name` is gone, and
   `src/interpreter/compiled_facts.rs` no longer calls `compute` for modes; the interpreter, the resolved engine and
   the JIT read `param_mode`, `receiver_mode` and `lent_mut` from the IR. The criterion 2 gate passes, and the
   criterion 4 gates show no new divergence.
2. The resolved engine runs `impl Drop` programs (the refusal in `src/interpreter/resolved/mod.rs` is gone), and a
   differential test asserts that the interpreter runs each `drop` at the same point as the compiled program.
3. The two ADR-0051 dogfood tests pass and leave `.config/known-test-failures.txt`.
4. `solve_literal_widths` and the text heuristics after it are gone; overflow and `usize` tests pass in the walker and
   the resolved engine from the IR width maps alone, and the criterion 3 gate holds.
5. `need_box` reads `escapes` and `lent_mut` from the IR; no `Debug`-text scan remains in
   `src/interpreter/resolved/island.rs`; the criterion 3 gate holds.
6. `by_value` in `src/interpreter/resolved/closure.rs` reads a per-capture fact; a differential test with a closure
   that mutates a captured value agrees with the compiled program.
7. `with_copies` reads `needs_copy`; no `Debug`-text scan remains in the resolved engine.
8. `src/check/moves.rs` and `src/check/borrow_moves.rs` no longer generate or scan Rust; the `wj check` move
   diagnostics tests pass unchanged.

Ranks 1 and 2 come first because every later gap reads their facts; rank 3 is small and improves the facts rank 2
consumes. Each gap is tracked as its own task.

## The typed IR series

The four open PRs build the `type` fact in shadow; nothing in the compiler or the interpreter calls it yet.

| PR | Covers |
|----|--------|
| #329 (Typed IR 1/4) | value types, type parameters, signatures and declarations (`src/typing`) |
| #333 (Typed IR 2/4) | statement and expression types, scopes and names (a new typed module under the IR, added by that PR) |
| #335 (Typed IR 3/4) | calls, methods, closures and patterns |
| #336 (Typed IR 4/4) | type parameters at calls |

What the series does not cover, and this list does: any mode fact (ranks 1, 2, 5, 6), copies (rank 7), widths as
a consumed fact (rank 4) and any consumer. The series is the foundation for criterion 6 and for rank 4 (a width is a
property of a type); once it lands, the remaining work is moving each consumer above onto the facts.
