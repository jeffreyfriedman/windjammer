---
status: accepted
last_verified: c5f404e22
---
# ADR-0041: Printing: `print` ends the line, `write` is exact

- **Status:** Accepted (2026-11-30)
- **Date:** 2026-11-30
- **Related:** amends [ADR-0039](0039-stdlib-one-way.md) (canonical surface, removal list, `wj fix`) and replaces the
  print rows of [ADR-0014](0014-surface-syntax-rust-isms.md) Phase 1; [ADR-0007](0007-target-tiers-conformance.md)
  (identical output on every backend), [ADR-0036](0036-runtime-errors.md), `docs/std_surface.toml`,
  `src/intrinsics/mod.rs`

## Context

Windjammer took its printing names from Rust: `println(msg)` prints a line, `print(msg)` prints without a newline,
`eprintln` / `eprint` and `stderr.println` / `stderr.print` do the same on stderr. A newcomer writes `print("hello")`
first, as in most languages, and gets output with no line ending. ADR-0039 asks for one canonical form per operation,
with no compatibility period, so the names are settled once, before more code is written against `println`.

Counts in this document were taken at commit `c5f404e22`.

## Decision

`print(msg)` prints a line. `stdout.write(msg)` and `stderr.write(msg)` write the text exactly, with no newline added.
`println` and `stderr.println` are retired. One canonical way, no compatibility period.

### Surface

| Form | Meaning | Replaces |
|---|---|---|
| `print(msg)` | write `msg` and a newline to stdout | `println(msg)`, `stdout.println(msg)` |
| `print()` | write an empty line to stdout | `println()` |
| `stdout.write(msg)` | write `msg` to stdout, nothing added | `print(msg)` (old meaning), `stdout.print(msg)` |
| `stderr.print(msg)` | write `msg` and a newline to stderr | `stderr.println(msg)`, `eprintln(msg)` |
| `stderr.write(msg)` | write `msg` to stderr, nothing added | `stderr.print(msg)` (old meaning), `eprint(msg)` |

The rule a reader keeps: **`print` ends the line; `write` writes exactly what it is given.** It holds for both
streams. `print(msg)` with no receiver is the stdout form, because printing a line to stdout is the common case
(8,959 of the 9,296 plain call sites across the Windjammer repositories).

### Why `stderr.print(msg)` for the stderr line, not `stderr.write("..\n")`

1. One rule for both streams. If the stderr line were `stderr.write("${msg}\n")`, the same word would mean "exact
   text" on stdout and "this is how you print a line" on stderr, and every stderr line would carry a hand-written `\n`.
2. A forgotten `\n` is silent. 203 stderr line call sites (192 `eprintln(`, 11 `stderr.println(`) would each need the
   newline placed inside the literal, or `msg + "\n"` when the argument is not a literal. Run-together error lines are
   the same class of bug this decision removes from stdout.
3. The migration stays a rename. `stderr.println(x)` to `stderr.print(x)` never touches the argument. Appending `\n`
   means editing string literals and interpolations, which is where a rewriter makes mistakes.
4. The newline is the platform's line ending decided in one place (the runtime), not in 203 literals.

Rejected: `eprint(msg)` as the stderr line (a Rust name, and its old meaning was "no newline"); a second bare
intrinsic such as `error(msg)` (collides with `std::log`); `print(msg, to: stderr)` (a named argument for a choice
that is always static, and no natural spelling for the exact-text form).

### `stdout.print(msg)` is not a form

`print(msg)` already says it. Under one canonical way `stdout.print(..)` is refused. It gets no automatic fix,
because it meant "no newline" before this change and would naturally read as "a line" after it: the message offers
both (`print(msg)` for a line, `stdout.write(msg)` for exact text). One use exists in the measured sources.

The asymmetry (bare `print` for stdout, `stderr.print` for stderr) is deliberate and small: the model is symmetric
(each stream has `print` and `write`), and the common stream has the short spelling.

### What `stdout` and `stderr` are

Unchanged by this ADR: reserved prelude names recognised as the receiver of these methods, not first-class
values. A local, parameter or import named `stdout` or `stderr` shadows them, by the ADR-0014 shadowing rule. Today
`Parser::lower_stream_method_call` matches the identifier text without a scope check, so `let stdout = run(cmd).stdout`
followed by `stdout.write(x)` would be captured: the implementation resolves the receiver first (gate T2 below).
First-class streams (`fn log(out: Stream)`) belong to a later `std::io` ADR; the method names chosen here are the ones
that type will have.

### Buffering (the one semantic addition)

`write` exists for prompts and progress output, so its text has to be visible when the program then waits.

- stderr is unbuffered.
- stdout is flushed at a newline when it is a terminal, before any read from stdin, and at exit (normal or failed).
- `stdout.flush()` forces it for the remaining cases (a progress bar with no newline and no read).

The cross-backend contract (ADR-0007) is on the bytes written, not on their timing, and is unchanged. The Rust backend
has two lowerings today (`windjammer_runtime::io::*`, and bare `print!` / `println!` when no runtime module is
imported, `src/codegen/rust/macro_conversion.rs`); both follow this rule.

## Canonical surface: rows that change

ADR-0039 "Canonical surface (snapshot)" and the intrinsic rows of `docs/std_surface.toml`:

| | type | method | signature | notes |
|---|---|---|---|---|
| remove | intrinsic | `println` | `println(msg: string)` | print a line to stdout; ... |
| remove | intrinsic | `print` | `print(msg: string)` | print without newline |
| remove | intrinsic | `stderr.println` | `stderr.println(msg: string)` | print a line to stderr |
| remove | intrinsic | `stderr.print` | `stderr.print(msg: string)` | print to stderr without newline |
| add | intrinsic | `print` | `print(msg: string = "")` | print a line to stdout; interpolate with "${x}", "${x:.2}", "${x:?}", "${x:>5}" |
| add | intrinsic | `stdout.write` | `stdout.write(msg: string)` | write text to stdout exactly, no newline added (prompts, progress) |
| add | intrinsic | `stderr.print` | `stderr.print(msg: string = "")` | print a line to stderr |
| add | intrinsic | `stderr.write` | `stderr.write(msg: string)` | write text to stderr exactly, no newline added |
| add | intrinsic | `stdout.flush` | `stdout.flush()` | make written text visible now |

Other rows that name the old forms and change with them: `debug` (no change in behaviour; its text says "print"),
R002's replacement column (`println(..)` and `stderr.println(..)` become `print(..)` and `stderr.print(..)`), R003's
pattern (`\b(println|print|panic)\(` becomes `\b(print|panic)\(` plus the stream forms), ADR-0014's Phase 1 bullet
list, and ADR-0036's context sentence about adding `println` calls.

## Removal rows (WJ0180)

Next free ids after R102. All are `action = "error"`.

| id | form | replacement | fix | Safe in any file? |
|---|---|---|---|---|
| R103 | `println(x)`, `println()` | `print(x)`, `print()` | auto | yes: `println` has only ever meant a stdout line |
| R104 | `eprintln(x)`, `stderr.println(x)` | `stderr.print(x)` | auto | yes |
| R105 | `eprint(x)` | `stderr.write(x)` | auto | yes |
| R106 | `stdout.println(x)` | `print(x)` | auto | yes |
| R107 | `stdout.print(x)` | `print(x)` for a line, `stdout.write(x)` for exact text | none | no: reported, never guessed |

The `!` spellings (`println!`, `print!`, `eprintln!`, `eprint!`) stay under R002; its fix writes the new canonical
form directly (`println!(..)` to `print(..)`, `print!(..)` to `stdout.write(..)`, `eprintln!(..)` to
`stderr.print(..)`, `eprint!(..)` to `stderr.write(..)`). The `!` forms are unambiguous in any file, because the new
dialect has no macros.

### The forms that changed meaning

Three spellings exist before and after with different meanings, so no pattern can tell an unmigrated call from a
migrated one:

| Spelling | Before | After |
|---|---|---|
| `print(x)` | no newline | line |
| `stderr.print(x)` | no newline | line |
| `stdout.print(x)` | no newline | refused (R107) |

These cannot be standing WJ0180 rows: the rewrite `print(x)` to `stdout.write(x)` is correct exactly once. Run twice,
it turns every migrated line print into a write and removes every newline in the program. ADR-0039 requires
`fix(fix(x)) == fix(x)`, so this rewrite carries a guard that says which dialect a file is in.

## Migration: `wj fix`

### Order

**The old `print` becomes `write` before `println` becomes `print`.** In the other order, old `print` calls and new
ones are the same token and every old no-newline call silently gains a newline.

The implementation makes the order structural instead of procedural: one pass per file over the **original** token
stream, with every rewrite decided from the original spelling, so the output of one rewrite is never the input of
another.

| Original token sequence | Written |
|---|---|
| `print(` (bare call, intrinsic) | `stdout.write(` |
| `stdout.print(` | `stdout.write(` |
| `stderr.print(` | `stderr.write(` |
| `eprint(` | `stderr.write(` |
| `println(` | `print(` |
| `stdout.println(` | `print(` |
| `eprintln(`, `stderr.println(` | `stderr.print(` |
| `print!(`, `println!(`, `eprint!(`, `eprintln!(` | as R002 above |

If an implementation ever splits this into passes, the first three rows run first; a mutation check (T5 below) fails
the build when they do not.

### The guard: which dialect is this file in

1. **A package (`wj.toml`).** The edition field is the marker (`edition = "2025"` today, read by `src/config.rs`).
   The print change belongs to edition `2026`. `wj fix` on a package below `2026` applies the whole table, then
   writes `edition = "2026"`, in one transaction (all files and the manifest, or nothing). On a package already at
   `2026` only R103-R106 and R002 apply: `print(` and `stderr.print(` are left alone.
2. **The compiler refuses an older edition.** There is no compatibility mode: building, checking or running a package
   whose edition is below `2026` is a new error (next free code, WJ0203 at the time of writing) whose fix is
   `wj fix`. This is what makes a silent newline impossible for packages: unmigrated code does not run.
3. **A loose file (no `wj.toml`).** Most of the compiler repository's 3,064 `.wj` files are loose tests, examples and
   scripts. The file is its own evidence: a file that contains any retired form (R103-R106 or a print macro) is
   old-dialect by proof, because the new dialect refuses those forms, and the whole table applies to it. After the
   rewrite it contains none, so a second run changes nothing.
4. **A loose file with only the changed-meaning forms.** It contains `print(` or `stderr.print(` and no retired
   form, so its dialect cannot be read from its text. `wj fix` reports it and exits non-zero. 21 files are in this
   state (windjammer 7, the game engine repository 13, windjammer-ui 1). The one-time migration of existing sources passes
   `--from-edition 2025`, which asserts the tree is old-dialect and applies the table to them too.
5. **`--from-edition 2025` cannot run twice.** It writes a stamp in the tree root it was given
   (`.wj/migrations.toml`: `print-line`, the commit, the file count) and refuses a tree that has the stamp or a
   package already at `2026`. It also requires a clean git tree, so the run is one reviewable commit.

Not rewritten, by the ADR-0014 shadowing rule: a call that resolves to a user function, a local or an import of the
same name (`fn println(s: string)` in `examples/verified/intrinsic_user_shadow.wj` and
`tests/spec/intrinsics/SPEC-INTR-009.wj`; `use std::log::*`), and any method call whose receiver is not the prelude
`stdout` / `stderr` (`cam.print()`, 219 `.write(` calls on files, ports and CSV writers).

Markdown fences (`--docs`) and Windjammer embedded in `tests/*.rs` strings follow the same rule, with the fence or the
string literal as the "file".

### Edge cases and how each is closed

- A hand-edited file that mixes both dialects (some `println` renamed to `print` by hand, others left) is
  classified old and its hand-migrated `print` calls become `stdout.write`. The compiler refuses the file before that
  (it still contains `println`), and the differential gate catches the output change for anything runnable. Rule for
  the migration: nobody renames by hand; `wj fix` does it.
- A loose old-dialect file that reaches the new compiler unmigrated and uses only `print(` runs and prints extra
  newlines. Nothing can detect that from the text. It is closed for the Windjammer repositories by the one-shot run
  (21 files) and for packages by the edition error. Lint W0019 (next free) covers the common tell: `print("...\n")`
  with a literal ending in `\n` warns "print ends the line itself; this prints a blank line after it", with no
  automatic fix.
- Older documentation and model training data say `print` adds no newline. The agent sheet, cheatsheets,
  `agent_index/builtins.txt`, `llms.txt` and `llms-full.txt` are regenerated in the same change (gates below), and
  WJ0180's message for `println` names the new rule in one line.

## Diagnostics

| Code | When | Text (primary) | Fix |
|---|---|---|---|
| WJ0180 R103 | `println(..)` | `println` is not a Windjammer function: `print(msg)` prints a line | machine-applicable |
| WJ0180 R104 | `eprintln(..)`, `stderr.println(..)` | use `stderr.print(msg)` to print a line to stderr | machine-applicable |
| WJ0180 R105 | `eprint(..)` | use `stderr.write(msg)` to write text without a newline | machine-applicable |
| WJ0180 R106 | `stdout.println(..)` | use `print(msg)` | machine-applicable |
| WJ0180 R107 | `stdout.print(..)` | `print(msg)` prints a line to stdout; `stdout.write(msg)` writes text without a newline | none |
| WJ0203 (new) | package edition below 2026 | this package was written before `print` meant "print a line"; run `wj fix` to migrate it | `wj fix` |
| W0019 (new, warning) | `print("...\n")`, `stderr.print("...\n")` | `print` ends the line itself; this also prints a blank line | none |
| unknown method | `stdout.foo(..)` | `stdout` has `write` and `flush`; `print(msg)` prints a line | did-you-mean |

No message mentions Rust. `wj explain` entries are generated from the removal table. Both new codes are verified free
at implementation time, and the catalog gate fails on a collision.

## Lowering

Built-in names are matched as strings in 25+ files outside the registry today. Step 0 of the implementation routes
those sites through `Intrinsic`; the rest of this section assumes it.

**Registry (`src/intrinsics/mod.rs`).** The four variants `Print`, `Println`, `Eprint`, `Eprintln` become one
`Print { stream: Stream, newline: bool }` (or four variants named `OutLine`, `OutWrite`, `ErrLine`, `ErrWrite`).
`from_call_name("print")` is the stdout line; `stream_method_intrinsic` maps `("stdout", "write")`,
`("stderr", "print")`, `("stderr", "write")`, `("stdout" | "stderr", "flush")`. `println`, `eprint`, `eprintln` leave
`from_call_name`; they exist only in the removal table. The canonical node carries the enum value, not an invented
callee name (`Call(Identifier("eprintln"))` today).

**Parser (`src/parser/intrinsic_lowering.rs`).** `lower_stream_method_call` resolves the receiver (shadowing) before
asking the registry. The macro lowering path goes away with ADR-0039 J.

**Rust backend.** `windjammer_runtime::io` gets new function names (`out_line`, `out_write`, `err_line`, `err_write`,
`out_flush`) and the old `print` / `println` / `eprint` / `eprintln` functions are deleted. The rename is required,
not cosmetic: if `io::print` kept its name and changed meaning, generated code linked against a runtime from the other
side of the change would compile and print the wrong thing. With new names, version skew is a compile error. The
no-runtime path keeps emitting `println!` / `print!` / `eprintln!` / `eprint!`, selected by `newline` and `stream`,
plus the flush rule. Sites: `src/codegen/rust/intrinsic_lowering.rs`, `src/codegen/rust/macro_conversion.rs`
(`runtime_io_print_fn`, `try_generate_print_macro`), `src/codegen/rust/macro_and_string_generation.rs`.

**Portable layer, Go, JS.** `PK::Print { newline, to_stderr, pieces }` keeps its shape; only the mapping from the
intrinsic changes (`src/codegen/portable/lower/intrinsics.rs`). The emitters are untouched
(`src/codegen/go/emit/expr.rs` `wjPrint` / `wjEprint`, `src/codegen/javascript/emit/expr.rs` `$print` /
`$eprint`). Those helper names are internal and mean "write"; they are renamed (`wjOut` / `wjErr`) in the same change
so no helper named `print` has the old meaning. The Go runtime (buffered stdout) gains the flush-before-stdin rule;
JS (`process.stdout.write`) needs none.

**Interpreter.** `src/interpreter/intrinsics.rs` and `src/interpreter/resolved/expr.rs` already branch on
`appends_newline()` / `writes_to_stderr()`; they follow the registry. `src/interpreter/caps.rs` lists
`["print", "println", "eprint", "eprintln"]` by string and asks the registry instead. Flush before stdin read.

**Other consumers that name the family** (all become registry predicates): `src/ir/effect_facts/sinks.rs`
(console effect), the analyzer's parameter, passthrough and string-optimization passes, return tracking, the
optimizer passes that list the format family, `src/linter/missing_value.rs`, `src/check/semantic/arms.rs`,
`src/resolve/prelude.rs`, `src/stdlib_scanner.rs`, `src/inference.rs`, and the language server's completion and
scope analysis.

## Test plan

Every gate lists the mutation that must make it fail; a gate that has not been seen to fail does not count.

| # | Gate | What it proves | Mutation that must fail it |
|---|---|---|---|
| T1 | Registry unit tests: each surface form maps to (stream, newline); `println` / `eprint` / `eprintln` map to nothing | the name table | make `print` map to `newline: false` |
| T2 | Spec cases `tests/spec/intrinsics/SPEC-INTR-*`: byte-exact stdout and stderr for `print`, `print()`, `stdout.write`, `stderr.print`, `stderr.write`, a mix on one line, and shadowing by a user `fn print`, a local `stdout`, an import | semantics, in the interpreter | drop the newline in the interpreter's `Print` arm |
| T3 | Backend conformance (`tests/backend_conformance_test.rs`, `tests/cross_backend_conformance_harness.rs`): the same programs through interpreter, Rust (runtime path and no-runtime path), Go, JS with identical bytes on both streams | the four lowerings agree | swap `to_stderr` in the portable mapping; emit `print!` for a line in the no-runtime path |
| T4 | Diagnostics oracle `tests/diagnostics_oracle/check/removed/`: R103-R107, WJ0203, W0019 with spans and fix edits; no primary message contains "Rust" | diagnostics and fixes | give R107 an automatic fix |
| T5 | `wj fix` order test: a file with `print("a")` then `println("b")` then `eprint("c")` then `stderr.println("d")` becomes `stdout.write("a")`, `print("b")`, `stderr.write("c")`, `stderr.print("d")`, and prints the same bytes | the ordering rule | run the `println` rewrite before the `print` rewrite (the result is `print("a")`; the bytes differ) |
| T6 | Idempotence property over the sources: `fix(fix(x)) == fix(x)`, including with `--from-edition 2025` refused the second time | the guard | remove the edition bump or the stamp |
| T7 | Dialect guard tests: package at 2025 (rewritten, edition bumped, atomic on a failing file); package at 2026 with `print(` (untouched); loose file with retired forms (rewritten); loose file with only `print(` (reported, exit non-zero); shadowed names (untouched) | no guess, no double rewrite | classify an ambiguous-only loose file as old without the flag |
| T8 | Differential output gate: every `examples/verified` program and `tests/spec` case is run with the pinned previous toolchain before the rewrite and with the new build after it; stdout, stderr and exit status must be byte-identical | the migration preserves behaviour end to end | skip the `print` to `stdout.write` row for one file |
| T9 | Surface gates of ADR-0039 (G1/G2/G6, `tests/agent_index_builtins_coverage_test.rs`, `tests/agent_docs_test.rs`, `tests/docs_truth_test.rs`, `tests/promise_registry_test.rs`): toml rows, `agent_index/builtins.txt`, agent sheet, `llms*.txt`, book fences all show the new forms; removal rows R103-R106 at 0 outside the ADR and oracle fixtures | one description of the surface | leave `println` in `builtins.txt` |
| T10 | String-match ledger: quoted `"print"`, `"println"`, `"eprint"`, `"eprintln"` outside `src/intrinsics` may only shrink, and reaches 0 in this change | the next rename is one file | add a `matches!(name, "print")` in the analyzer |
| T11 | Runtime skew test: generated Rust from the new compiler against the previous `windjammer-runtime` fails to compile | no silent cross-version flip | keep `io::print` as an alias |
| T12 | Prompt test: `stdout.write("name: ")` then a stdin read, under a pseudo-terminal and under a pipe, on every backend: the prompt bytes arrive before the read blocks | the buffering rule | remove flush-before-read in one runtime |
| T13 | Drift gate (`tests/drift_contract_test.rs`, drift corpus) rerun after the migration | interpreter and compiled still agree | covered by T3's mutations |

## Call sites

Plain `.wj` sources, lexical count (strings and comments included), excluding build output and vendored directories.
The first column is this repository; the total is across the Windjammer repositories.

| Form (old) | Becomes | windjammer | Total |
|---|---|---:|---:|
| `println(` | `print(` | 7,557 | 8,959 |
| `print(` | `stdout.write(` | 65 | 126 |
| `eprintln(` | `stderr.print(` | 159 | 192 |
| `eprint(` | `stderr.write(` | 1 | 1 |
| `stderr.println(` | `stderr.print(` | 9 | 11 |
| `stderr.print(` | `stderr.write(` | 3 | 3 |
| `stdout.println(` | `print(` | 3 | 3 |
| `stdout.print(` | `stdout.write(` (old dialect) | 1 | 1 |
| **plain calls** | | **7,798** | **9,296** |
| `println!(` | `print(` | 91 | 1,891 |
| `print!(` | `stdout.write(` | 0 | 1 |
| `eprintln!(` | `stderr.print(` | 3 | 50 |
| `eprint!(` | `stderr.write(` | 0 | 0 |
| **macro forms** | | **94** | **1,942** |
| **all `.wj` call sites** | | **7,892** | **11,238** |

Of these, the calls whose meaning changes (the ones the ordering rule protects) are 131: `print(` 126,
`stderr.print(` 3, `stdout.print(` 1, `print!(` 1. `println()` / `println("")` empty-line calls: 322
(windjammer 155, the game engine repository 167).

Outside plain `.wj` sources, in this repository:

| Where | `println(` | `print(` | stderr line forms |
|---|---:|---:|---:|
| `tests/**/*.rs` (Windjammer embedded in Rust strings) | 1,771 | 107 | 21 |
| Markdown (`docs/`, `README.md`, `agent_index/`, `llms*.txt`) | 1,171 | 12 | 11 |
| `std/` | 33 | 1 | 0 |

Files that need the dialect guard's explicit path (changed-meaning forms and no retired form): 21 (windjammer 7,
the game engine repository 13, windjammer-ui 1). User definitions that shadow a print name: `fn println` in 2 files (both are
shadowing tests), one `pub fn print(self)` method in the game engine repository.

Manifests to move to edition 2026: 270 `wj.toml` files across the Windjammer repositories, 101 of them here.

## Implementation order

1. Registry clean-up: one intrinsic node, no quoted print names outside `src/intrinsics`; T10's ledger at 0. No
   behaviour change; lands on its own.
2. New surface in the registry, parser, runtimes and four engines; T1-T3, T11, T12.
3. Removal rows, WJ0203, W0019, edition 2026; T4.
4. `wj fix` table, guard and stamp; T5-T7.
5. Source migration, one commit per repository, with T8 as the gate: this repository first (sources, embedded
   fixtures, docs), then the others. The game engine repository takes the ADR-0014 macro migration in the same run (1,790 print
   macros).
6. Docs, agent sheet and index regenerated; T9, T13.

Steps 2-4 are one merge: the tree is never in a state where both meanings of `print` compile.

## Consequences

- Every existing Windjammer program is migrated by `wj fix`; a package at an older edition does not build until it is.
- `println`, `eprintln`, `eprint`, `stdout.println`, `stdout.print` and `stderr.println` are compile errors with a
  one-line replacement.
- `stdout.write`, `stderr.write` and `stdout.flush` are new; stdout gains a defined flush rule on every backend.
- `windjammer-runtime` renames its `io` printing functions, so a compiler and runtime from different sides of the
  change fail to link instead of printing differently.
