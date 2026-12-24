# Automated invariant gates

Every class of defect that was once found by inspection has a gate that fails for the whole class. A gate has an
**independent oracle** (not derived from the code under test), a **corpus** (repo programs plus generated ones),
**mutation self-tests** (the gate is fed deliberately broken input and must reject it) and, where the product is not
there yet, a **ratchet** file that may only shrink. All gates below run in `cargo test --release --test all` and in
`scripts/merge_gate.sh` (mandatory before a merge, see AGENTS.md).

## Promise, differential and capability gates

Why these exist: bugs were found only when someone asked ("does the eject command exist?", "is `wj check` really checking?").
Tests verified what implementers chose to test, mostly positive cases, never the product's promises; modes were
never compared with each other; capabilities existed in code but not in the CLI; two drivers drifted.

| Gate | Test | Oracle | Corpus | Self-tests | Ratchet |
|---|---|---|---|---|---|
| **Promise registry** | `promise_registry_test.rs` | the clap tree of `wj` (every subcommand and long flag), `docs/reference/errors.md` (every code), quoted README sentences; each needs a positive AND a negative acceptance case that passes through the installed binary (sandbox: binary alone, empty PATH, private HOME and TMPDIR). Which promises a case covers is read back from clap's parse of its arguments and from its expected output, never declared | `tests/promises/*.toml` (~150 cases) | always-exit-0 mutant binary must fail every negative case; audit rejects missing negatives, short flags map to long names, a new clap flag is detected, a loose ratchet is detected | `docs/promises.toml` `max_pending` (pending promises), `xfail` cases document known bugs and fail when fixed |
| Docs mention only real commands | same file | clap tree | inline/fenced `wj` commands in README, WHY, agent guide, llms.txt, AGENTS.md | unknown command/flag detected | none |
| Every documented code is explainable | same file | `wj explain CODE` exits 0 and names the code | `docs/reference/errors.md` | n/a | none |
| Typed JSON parity (ADR-0027) | `json_conformance_test.rs` | one corpus (`// expect:` lines from serde derive, the compiled path) that the interpreter's serde seed must reproduce byte for byte; `enc ` lines re-printed by Python's `json` module as a wire-format oracle independent of serde | `tests/json_conformance/*.wj` (structs, nested, Option, Vec, widths, enums, `@json` attributes, error paths) | `harness_reports_a_wrong_expectation`; `typed_json_is_pure` has a `@pure` + `println` control | none (every case must pass in both engines) |
| **Dead capabilities** | `capability_reachability_test.rs` | name-based call graph over `syn` ASTs from the entry points `wj`, `wj-lint`, the LSP and MCP servers (the legacy `windjammer` binary is not an entry point); test-only callers never count | all of `src/`, LSP and MCP crates | hand-labeled programs (methods need their type reached, trait-impl methods need the type, private items need their module, `include!` files, test-only use is dead) | `docs/reachability-allowlist.toml` (`[dead_files]` exact set with reasons, `[dead_pub_fns]` per-file counts); intended library API: `[library_api]` in `docs/MODULE_MAP.toml` |
| **Shared program analysis** | `program_analysis_test.rs`, `stage_counters_test.rs` | sharing off (`WJ_NO_SHARED_ANALYSIS=1`, every consumer computes for itself) and verify mode (`WJ_VERIFY_SHARED_ANALYSIS=1`, every reuse recomputed and compared) | check-negative mutants, diagnostics oracle, move and drift repros, inference corpus, the 517-line program, a two-file project | key tests (one name two texts, second pass keyed by merged files), per-stage counters assert the shared path is taken | stage ledger pins only shrink |
| **Single driver** | `single_driver_parity_test.rs` | clap trees of `wj` and the legacy `windjammer` | both drivers | missing-subcommand detection | `LEGACY_ONLY` (today: `eject`) |
| **check vs build** | `check_build_differential_test.rs` | the build pipeline (`wj build --no-cargo` + `rustc --emit=metadata`) and labeled mutation operators (each operator's output MUST be rejected) | 16 operators x 3 seeds over a seeded base program, controls, the interpreter corpus | classification table, generator determinism, every operator changes and marks the program | `tests/check_vs_build_known.toml`: `check-miss.<op>`, `check-false-error.<op>`, `pipeline-accepts-invalid.<op>` counts, exact (CHECK_DIFF_BLESS=1 after a fix) |
| **Interpreter vs check** | `interpreter_check_parity_test.rs` | `wj check` (the compiler front end): `wj run --interpret` refuses, before running anything, every program `wj check` rejects, and never refuses one it accepts | the labeled mutation operators of `common/check_diff_gen.rs` (each MUST be rejected) at 2 seeds, controls, `tests/interpreter_corpus` | permissive/over-strict/crashed-for-another-reason outcomes are each detected | none (any disagreement fails) |
| **Std item imports** | `bug_std_import_of_undeclared_item_test.rs`, `std_functions_surface_test.rs` | the runtime crate's own source (top-level `pub` items and `pub use` re-exports of `crates/windjammer-runtime/src/<m>.rs`) and `std/<m>.wj`, scanned into `STD_ITEMS`: `use std::<m>::<item>` lowers to `use windjammer_runtime::<m>::<item>`, so an item outside the scan is an `E0432` the check must report first (`WJ0006`) | every item and function the tables list for each judged module, alone and in a group (none may be refused); the missing-item and group cases | the scanner reads a glob re-export as unknown (the module is not judged) and a `macro_rules!` that expands to a `pub` item as unreadable; a table edit without regeneration fails the freshness gate | none |
| **Ordering methods by declaration** | `ordering_methods_by_declaration_test.rs` | the compiled build (rustc): a value has `min`/`max`/`cmp`/`partial_cmp`/`lt`.. and `Iterator::min`/`max` only through its type's declarations (`@derive(Ord)`, `impl Ord`, its own method, a bound `T: Ord`); numbers have them built in | loop, typed and untyped closure, direct call, enum, `cmp`, generic `T` with and without the bound, a call breaking `T: Ord`, `Option`, iterator over structs and floats; declared controls (derive, `impl Ord` with its own `cmp`, own `min`, trait `min`, bound) | each case fails with the fix reverted (check silent, interpreters returned a struct by a field-wise compare) | none (every case must hold in `wj check` and both interpreters) |
| **Drift gate** | `scripts/wj/drift_gate.wj` ([DRIFT.md](DRIFT.md)) | the tree walker (reference semantics) for the resolved engine; rustc via the compiled backend for both | engine parity corpus, fast paths, generated loops, packed vectors, every test of a pinned ecosystem snapshot (~1400 cases), value-position programs | `drift_selftest.wj` (planted new/changed/vanished/grown/vacuous divergences); engine mutant (bare-`None` fix removed) fails the corpus | `tests/drift_corpus/known_divergences.txt`: shrink-only; a vanished divergence fails until its line is deleted |
| **Interpreter mutants reach their code** | `mutant_reach_gate_test.rs`, helper `tests/common/mutant.rs` | the program's own run without the mutant: `mutant::killed` / `mutant::spared` run it first and require the test's reach predicate (a `[fast]`/`[fallback]` counter, a `[jit]` verdict, the interpreter's own error text, the expected output) before judging the mutant, and `killed` refuses a kill predicate that already holds on that run. A runner gets the mutant only as an `Arm`, which a test cannot build with a name in it | every `tests/**/*.rs`: no source but the helper spells the mutant variable or the hidden `--jit-mutant` flag (clearing it is `mutant::Arm::NONE.apply`) | stand-in runners: an unreached baseline, a vacuous kill predicate, a survivor and a changed program are each reported; a raw switch is found in each spelling, a comment mention is not | none (any raw use fails) |
| **Test paths and `file://` URLs are right on every OS** | `plain_paths_test.rs`, helper `tests/common/plain_paths.rs` | `git clone` through the URL of a repository whose name holds a space, `#`, `%41` and `é`; path pairs written by hand from the Win32 naming rules (verbatim, drive, UNC, device names) | text scan of every `.rs` file under `src`, `tests` and `crates` for a path formatted straight into a `file://` string | planted hand-built URLs are found; comments and numbered document URIs (`file:///test1.wj`) are not | none (a hand-built URL fails) |
| **A quiet build hides only its own narration** | `build_narration_is_per_build_test.rs` | numbered lines written straight to fd 1 by another thread while in-process builds run (every line must arrive, and the builds' own warnings must not); a text scan of the build pipeline for raw `print!`/`println!`/`eprint!`/`eprintln!` and for parallel iterators that do not carry the narration switch | every file outside `src/interpreter`, `src/bin`, `src/test_runner`, `src/toolchain`, `src/main.rs` and `src/narration.rs`; a program whose build prints parser warnings | planted raw prints (bare, in a closure, `std::`-qualified, in a match arm) and an uncarried `into_par_iter` are found; the narration macros, prints inside strings and comments, and a variable named `print` are not | none (a raw print in the pipeline fails) |
| Interpreter vs compiled | `interpreter_differential_test.rs` (existing) | Python reference models + compiled Rust | `tests/interpreter_corpus` | print-faking program, source mutants | none |
| All backends vs independent oracle | `backend_conformance_test.rs` (existing, default suite) | known-answer vectors, Python models, generator evaluator | `tests/conformance_programs`, generated programs | injected backend bugs | `docs/backends/` support manifest |
| **Spec on every backend** | `spec_backends_test.rs` (the in-process interpreter run is `spec_conformance_test.rs`) | `// expect:` lines written from the language spec | `tests/spec/**` (lands with wt/lang-spec); interpreter, Rust, JS by default, + Go, TS with `WJ_SPEC_FULL=1` | WRONG vs REJECTED classification | `tests/spec_backend_status.tsv`; WRONG (ran, wrong output) is reported first and separately from REJECTED; `// xfail: Q-NNN` must exist in `docs/spec/OPEN_QUESTIONS.md` |
| **Structured concurrency (ADR-0004, WJ0190/WJ0191)** | `concurrency_surface_test.rs`, `analyzer::task_structure` and `check::tasks` unit tests | expected output written by hand in each `tests/conformance/concurrency/*.wj` header, compared under six schedules (output may depend only on `wait()`, `recv()` and scope exit); diagnostics against the documented codes and fix texts; `wj fix` output compared with a hand-written migration and then run | conformance programs, five WJ0190 shapes (statement, `_`, unused name, dropped `Task`-returning call, loop body), three WJ0191 forms | mutant build with the WJ0190 check off and the parser accepting `<-`: named assertions fail (see PLAN.md stage 1) | none |
| **Explicit `mut` (ADR-0002, WJ0051)** | `local_mutability_test.rs`, `local_mutability_precision_test.rs`, `core_surface_rustc_test.rs` | precision: rustc's `unused_mut` on the compiled program (a binding WJ0051 reports must be one rustc needs `mut` for); receiver modes of `std/rust_core.wji`: rustc accepts each non-`&mut self` call on an immutable binding and rejects each `&mut self` one; fix: applying every fix leaves no WJ0051 and no other new diagnostic; check, build and `run --interpret` print the same block | verified examples by default; every single-file corpus with `--ignored`; positive/negative unit programs | `the_oracle_flags_a_mut_that_is_never_needed`; `receiver_modes_agree_with_rustc` names the wrongly declared entry | none (any false positive fails) |
| **One place, one name (WJ0219)** | `edit_marker_check_test.rs` (`one_place_twice_is_refused_whatever_the_callee`) | the call's own arguments: two `edit` places of one call (or the receiver and an `edit` place) that overlap are refused whatever decides the callee's markers, since the rule reads no declaration | one program per route the check takes to a call: declared function, declared method, receiver, path call (declared and not), closure value, function value of unknown type, `fn` parameter, undeclared std function, undeclared method on a known and on an unknown receiver, a core method name on an unknown receiver | the check built with the undeclared-callee route returning before the overlap check (as it once did) fails the `undeclared_*`, `path_call_undeclared` and `core_method_name_unknown_receiver` rows; a call through a value of unknown type that skips it fails `fn_value_of_unknown_type` | none |
| **Codegen determinism** | `codegen_determinism_test.rs` | the output of the same build in another process (fresh hash seeds) with another rayon thread count | every verified example and conformance program, 3 runs (6 runs x 4 backends with `WJ_DETERMINISM_FULL=1`) | divergence detector | `tests/determinism_known.txt` (cause required) |
| Hash iteration in codegen paths | same file (`common/hash_iteration_lint.rs`) | text lint: iteration over `HashMap`/`HashSet` names in `src/codegen`, `src/ir`, `src/analyzer` | those trees | labeled snippet | `tests/determinism_hash_iteration.toml` (per-file counts, DETERMINISM_BLESS=1 to tighten) |
| **fmt / fix preserve behavior** | `fmt_fix_semantics_test.rs` | the interpreter run of the untouched program | interpreter corpus at 2 seeds + verified examples; for fix, each program is first rewritten into the deprecated surface (`println!`, `{}` templates, `vec![]`) | `unfix` produces the legacy surface | `tests/fmt_fix_known.txt` |
| **eject == build** (scaffold) | `eject_equivalence_test.rs` | `wj build --no-cargo` output, compared modulo comments | verified examples | comment-insensitive comparison | `EJECT_AVAILABLE` flips when wt/eject lands |
| Docs examples == interpreter | `docs_truth_test.rs` (existing) | interpreter output recorded in the docs | `sh,verify` fences | see docs/CONTRIBUTING-docs.md | docs-truth baselines |

### Heavy, opt-in tools

- **Coverage** (`scripts/coverage.sh`, cargo-llvm-cov): line/branch coverage of `src/` per top-level module by a test
  scope (default: the user-facing acceptance suites); baseline in the coverage JSON the script writes under `docs/generated/`, a module may not drop
  by more than 0.5 points. The report lists the biggest uncovered user-facing files. The installed-binary sandbox
  forwards `LLVM_PROFILE_FILE`, so lines run by the `wj` subprocess count.
- **Mutation testing** (`scripts/mutants.sh`, cargo-mutants): mutates the CLI, test runner, linter and checker files
  and runs the acceptance suites against each mutant; survivors are recorded in a text file the script writes under `docs/generated/`.
  Nightly / CI-optional (each mutant rebuilds the compiler).
- **Codegen equivalence** (`scripts/codegen_equiv.sh [BASE]`): for a branch that moves or decomposes compiler code and claims
  no change in output. It builds the compiler at BASE (default: the merge-base) and at the checkout, runs `wj build --no-cargo` with both
  on every tracked `.wj` file under `tests/` and `examples/`, and requires the same exit code and byte-identical Rust.
  `--selftest` plants a changed byte, a lost file, an extra file and a changed exit code, and each must be caught.

### Adding to a gate

- New `wj` flag or subcommand: add a `[[promise]]` to `docs/promises.toml` and a positive and a negative case in
  `tests/promises/<command>.toml`. A known bug is an `xfail = "BUG: ..."` case, not a missing test.
- New module: make it reachable from `wj` (or the LSP/MCP server), or list it under `[library_api]`.
- A nondeterministic build: fix it (BTreeMap/IndexMap or sort); `tests/determinism_known.txt` only shrinks.
- New interpreter mutant test: run it through `mutant::killed` (or `spared`) with a reach predicate that the program
  without the mutant must show and that a front-end rejection or a refused path could not, so a mutant is never judged
  on a program that stops before its code.

## Span and diagnostic-location gates

Every class of defect that was once found by inspection has a gate that fails for the whole class.
A gate has three parts: an **independent oracle** (not derived from the code under test), a
**corpus** (every `.wj` in the repo plus generated sources), and **mutation self-tests** (the gate is
run against deliberately broken input and must reject it). Known violations live in ratchet files
that may only shrink. Rule: a bug found by inspection lands with a class-level gate (AGENTS.md,
hardening rule 12).

Run all span/diagnostic gates: `cargo test --release --test span_oracle_suite`
(`SPAN_ORACLE_VERBOSE=1` prints one example per violation class; `SPAN_ORACLE_BLESS=1` tightens
ratchet files, never loosens them; `SPAN_ORACLE_BLESS=force` re-baselines after a merge brought in code or
corpora from other branches, and the diff is reviewed).

### Position convention (one definition, used everywhere)

| Quantity | Convention |
|---|---|
| line | 1-based; a line ends at `\n` only (a `\r` before it is an ordinary column) |
| column | 1-based, counted in Unicode scalar values (not bytes, not UTF-16 units); a tab is one column |
| byte offset | 0-based, half-open `[start, end)`, always on a char boundary |
| LSP position | 0-based line, `character` in UTF-16 code units (`byte_to_lsp_position`, `lsp_position_to_byte`) |
| token / node span | starts at the first character of the token itself (never at preceding whitespace or comments) |

This matches `docs/diagnostics-schema.json` (v2) of `wj check --json`. The definition and the validators
live in `src/error/span_check.rs`; the tests recompute everything with a naive independent
implementation (`tests/common/span_oracle/naive.rs`) and cross-check.

### Gates

| # | Gate | Oracle | Corpus | Mutation self-tests | Ratchet |
|---|---|---|---|---|---|
| 1 | **Lexer spans** (`lexer_gate.rs`): byte range slices to exactly the token's lexeme, line/col recomputed from the byte offset (start and end), tokens ordered and non-overlapping, gaps contain only whitespace/plain comments (lossless: tokens + trivia reproduce the file), `Eof` is the empty range at the end, no panics | `lexeme.rs` (spelling of every token, exhaustive `match` over `Token`), `naive.rs` | all repo `.wj`, ~3000 generated sources (unicode, tabs, CRLF, BOM, comments, interpolation, raw strings, number-suffix backtracking), hand-written edge cases | 14 mutants (column/line/byte off by one, end wrong, mid-char, overlap, dropped token, wrong kind, missing Eof, byte-vs-char column) | `lexer_panics.txt` (empty) |
| 2 | **AST spans** (`ast_gate.rs`): every node has a span; range valid, on char boundaries, non-empty; line/col consistent; inside its parent; siblings ordered; first and last token legal for the node kind; slice re-parses to the same expression kind and consumes all tokens | `ast_oracle.rs`, `naive.rs` | all repo `.wj` that parse | 14 mutants over a hand-built AST + span table | `ast_location_classes.txt` (counts per rule/kind), `ast_parse_failures.txt` |
| 3 | **Diagnostic location oracle** (`diag_gate.rs`): every diagnostic is declared by an inline `//~` marker with exact line, column, length (when the producer has one), severity, code and message substring; no unannotated diagnostic, no unmatched marker, no diagnostic without a real location. Two producers: `wj check` (`check::check_sources`, all `WJxxxx` errors and lints, exact length) over `tests/diagnostics_oracle/check/` (drafted from `tests/diagnostics/cases` with `generate_check_markers`, then frozen), and the legacy parser + `RustLeakageLinter` path (`wj lint`) over `tests/diagnostics_oracle/` | marker files; the `//~` comments themselves are also a regression test (a diagnostic must not jump into a comment that mentions the name) | the annotated corpora + every repo `.wj` (also `validate_report_spans` on the check report of each) | 10 mutants of `compare`, marker grammar tests, strict-mode `Diagnostic::at` panics | `unannotated_check_diagnostics.txt`, `unannotated_diagnostics.txt` (file + codes), `check_invalid_spans.txt` |
| 4 | **Assertion layer + `--json` validation** (`src/error/span_check.rs`, `misc_gate.rs`): `SourceLocation::new` and the parser's diagnostic emitters panic in strict mode (debug builds, tests that call `set_strict(true)`) on a zero line/column or reversed range; `validate_report_spans(report, source_of)` validates every span of a `wj check --json` report (missing fields, byte/char column confusion, start after end, past EOF, mid-char, secondary spans, fix edits) | `validate_span` | synthetic reports | 7 bad-span classes | none |
| 5a | **LSP / UTF-16** (`misc_gate.rs`): byte -> (line, UTF-16) -> byte round-trips at every char boundary of 300 repo files; independent UTF-16 length oracle; lexer columns convert consistently | `naive::utf16_len` | repo `.wj` | split-surrogate and past-EOL cases | none |
| 5b | **Source maps** (`sourcemap_gate.rs`; maps from `wj build --source-maps`, `codegen/rust/source_map_align.rs`): every `.rs.map` mapping names an existing Rust line, a `.wj` line with code (a column, when present, is a token start), and the first word of the statement occurs on the mapped Rust line | lexer token starts + text of both files | compiled `examples/verified` programs + a CRLF/unicode program | 5 mutants | `sourcemap_compile_failures.txt` |
| 5c | **Formatter edits** (`misc_gate.rs`): applying `document_edits` yields `format_source`'s output, edits are ordered and in range, formatting preserves the token stream | token stream | formatter fixtures, verified examples, CRLF/unicode/multi-line-string cases | n/a | none |
| 6a | **Every parse error is located** (`misc_gate.rs`): ~900 fuzzed broken programs; every parse error carries `file:line:col` and that position exists in the mutated source; no parser panics | `diag_oracle::location_in_message`, `naive::offset_of` | 150 small repo programs x 6 mutations | n/a (vacuity check: >100 errors) | `parser_panics_on_broken_input.txt` |
| 6b | **Multi-line constructs and CRLF** (`misc_gate.rs`): the line of a token after multi-line strings, raw strings, comments and interpolations is exact for `\n` and `\r\n` | line count of the text | generated | covered by gate 1 mutants | none |
| 6c | **Legacy AST locations** (`misc_gate.rs`): reads of the inference-identity `Expression::location()` in diagnostic-producing code (`linter`, `resolve`, `cli`, `ide_analysis`, `error`) may only shrink | text scan | `src/` | n/a | `legacy_ast_location_reads.txt` |

Other automated invariant gates in the compiler (not span related) are listed in
`docs/TESTING_STRATEGY.md` and `tests/architecture.rs` (module layering, file-size ratchets).

### Writing a new diagnostic test

Add `tests/diagnostics_oracle/<name>.wj` with markers, never an ad-hoc `assert!(stderr.contains(":3"))`:

```
fn main() {
    let v = lookup().unwrap()
//~@13 ERROR W0002 explicit .unwrap() call
    println!("{}", x)
//~ ^^^^^^^^^^^^^^^^^ WARN W0008
}
```

See the module comment of `tests/common/span_oracle/diag_oracle.rs` for the full marker grammar
(`//~ ^^^` underline in the same character columns, `//~@col[+len]`, `//~@eof`).

### What the span log is, and what it is not

`Expression::location()` / `Statement::location()` are *not* spans: they are the position of the token
after the node and are shared by nested nodes (the numeric inference passes key on them). Diagnostics,
lints and source maps use the parser's span log (`Parser::enable_span_log`, `span_snapshot`;
`src/parser/span_log.rs`). Migrating the remaining readers (gate 6c) is tracked by the ratchet.

## Release scorecard

`scripts/wj/release_scorecard.wj` computes the fixed release definition ([docs/RELEASE_SCORECARD.md](../RELEASE_SCORECARD.md)).
`-- --check` (merge gate) renders a fresh page and JSON into a scratch directory and fails when that render breaks the
definition's structure or evidence rules (the generator is broken); `-- --check-committed` (weekly routine and merge train,
`docs/ROUTINES.md`) fails when the committed page or `docs/generated/release_scorecard.json` no longer matches the script or
is more than 14 days old; `-- --selftest` (`tests/release_scorecard_script_test.rs`) runs the fixtures in `tests/fixtures/release_scorecard/`:
a RED tree on which every criterion must be RED, a GREEN tree on which every one is GREEN, and absent or old result files
that must show MISSING or STALE.
