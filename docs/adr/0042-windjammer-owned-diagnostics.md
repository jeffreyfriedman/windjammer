---
status: proposed
last_verified: c5f404e22
---
# ADR-0042: Windjammer-owned diagnostics and run-time errors

- **Status:** Proposed
- **Date:** 2026-11-30
- **Related:** [ADR-0005](0005-error-strategy.md) (front-end checking vs rustc translation; this ADR fixes the
  contract its option C left open), [ADR-0036](0036-runtime-errors.md) (run-time reports; this ADR replaces the
  Rust-shaped head and extends the report to compiled runs), [ADR-0030](0030-interpreter-rejects-what-rustc-rejects.md)
  (the interpreter refuses what the compiled build refuses), [ADR-0037](0037-agent-cost-levers.md) (agent error
  format), [ADR-0007](0007-target-tiers-conformance.md) (identical behaviour on every backend),
  `docs/DIAGNOSTICS.md`, `docs/diagnostics-schema.json`, `src/diagnostics/MODULE.md`

## Context

Rust is one of Windjammer's backends. A person who writes Windjammer should never need to know that to read an
error. Most of the path is already built:

- `wj check` is a front end of its own and reports `WJ` codes without invoking rustc (`docs/DIAGNOSTICS.md`).
- Errors that only rustc finds are translated to `WJ` codes by `src/error_mapper.rs`,
  `src/diagnostics/rustc_map.rs` and `src/diagnostics/rustc_text.rs`, with `origin: "rustc_mapped"`.
- A rustc error with no translation becomes `WJ0099`, never raw rustc text.
- The interpreter reports run-time failures with a span, the Windjammer frames and the live bindings, and the codes
  `WJ0170` to `WJ0172` in JSON (ADR-0036).

Four gaps remain, measured at commit `c5f404e22`:

1. **Rust's codes are still part of the user's vocabulary.** `src` names 62 distinct rustc `E0xxx` codes in 117
   files; more than half of the mentions are outside the Rust backend. `wj explain` prints a "Rust equivalents" line
   and answers to rustc codes, and the registry (`src/diagnostics/codes.rs`, `src/error_codes.rs`) carries
   `rust_codes` as a user-facing field.
2. **The translation reads rustc's sentences.** `src/diagnostics/rustc_text.rs` picks the Windjammer code and
   message from the rustc code plus the wording of rustc's message (`msg.contains("function")`, text between two
   markers; 16 sites). `src/error/runtime_text.rs` classifies interpreter messages the same way. A rustc release
   that rewords a message silently changes what a Windjammer user reads.
3. **A crash speaks Rust.** A failed run prints `thread 'main' panicked at p.wj:3:5:` followed by Rust's own
   sentence. The interpreter reproduces that wording (`src/interpreter/error.rs`) so that the two engines agree, and
   ADR-0036 left the compiled runtime with Rust's panic message.
4. **Some lint and catalog text explains Windjammer by reference to Rust** ("carried over from Rust"), and ownership
   messages use the borrow checker's terms.

The first error and the first crash are where a new user forms an opinion of the language. This ADR makes both
Windjammer's own, and puts a gate behind each rule so it stays that way.

## Decision

### 1. One code space, Windjammer wording

Every diagnostic a user can see has a `WJ` code (errors) or a `W` code (lints), a Windjammer message, and a help
line that says what to write. This holds for `wj check`, `wj build`, `wj run` in both modes, `wj test`, the language
server and every `--error-format`.

Human output never contains a rustc code, and no primary message, help or fix text contains `Rust`, `rustc`,
`cargo`, `crate`, `lifetime`, `borrow checker`, `thread '` or `panicked`. Ownership messages state the situation and
the remedy in terms the language documents:

```
error[WJ0007]: `items` was given to `total` on line 4 and is used again here
 --> report.wj:6:12
 6 |     print("${items.len()}")
   |            ^^^^^
help: pass a copy on line 4 (`total(items.clone())`), or use `items` before the call
```

Where the backend's own code is useful (compiler development, bug reports), it travels as structured data, never as
text for the reader: a `backend` member on the diagnostic in `--json` output, and one trailing `backend:` line under
`--verbose`.

```json
{"code":"WJ0003","origin":"rustc_mapped","backend":{"tool":"rustc","code":"E0308"}, "...":"..."}
```

`wj explain` takes `WJ` and `W` codes. Given a rustc code it answers with one line naming the Windjammer codes that
cover it, from the same table as the mapping below, and exits non-zero. The "Rust equivalents" line leaves
`wj explain` output; the relation stays in the table for tooling.

A note written for people arriving from another language ("coming from Rust: ownership is inferred here") is allowed
as a secondary note. It is never the explanation.

### 2. Backend errors are mapped by declaration

One table is the only place that knows rustc codes: `src/diagnostics/backend_map.toml`, loaded by
`src/diagnostics/rustc_map.rs`. Each row declares

| Field | Meaning |
|---|---|
| `backend_code` | the rustc code (`E0425`) |
| `site` | the kind of Windjammer node the error is located on (`call.callee`, `expr.name`, `type.name`, `use.path`, `cast`, `method.name`, `field.name`, `struct.literal`, `match`, `assign.target`, `closure.capture`, ...), or `any` |
| `code` | the registered `WJ` code |
| `needs` | the facts the message is built from (`name`, `expected_type`, `found_type`, `receiver_type`, `missing`), all taken from the Windjammer program |

The inputs to the lookup are structured:

- the rustc code and primary span from rustc's JSON output;
- the Windjammer node at that span, from the source map. `src/source_map.rs` records, for each generated region, the
  `.wj` span and the node kind that produced it. The generator knows this when it emits the code, so it is a
  declaration, not a guess.

The message is rendered from the Windjammer side: the name is the identifier at the node, the types are the checker's
types for the expression and its context, spelled as Windjammer types. Rustc's message text, labels, notes and
suggestions are not read to choose a code or to fill a message. They are carried through only inside the `backend`
member, for bug reports.

Today's `E0425` is the example: the choice between `WJ0001` (unknown value) and `WJ0002` (unknown function) is made
by searching rustc's sentence for the word "function". Under this ADR it is two rows, `(E0425, expr.name) -> WJ0001`
and `(E0425, call.callee) -> WJ0002`, and the name comes from the `.wj` identifier.

When a row's `needs` cannot be satisfied (the checker has no type for the node), the diagnostic keeps its code and
uses the row's general wording without the missing detail. Each such case is counted as a fact gap (gate G4).

Other backends that can reject generated code (Go, JavaScript tooling) get rows in the same table with their own
`tool` value. The rule is the same for all of them.

### 3. Unmapped backend errors are one internal error

An error that matches no row is `WJ0099`, and `WJ0099` is the only internal-error code for this path. Its text says
whose problem it is:

```
error[WJ0099]: internal error: Windjammer generated code that its backend refused
 --> report.wj:6:12
 6 |     print("${items.len()}")
   |            ^^^^^
help: this is a bug in the compiler, not in your program. Please report it with the smallest `.wj` file that
      reproduces it. `wj build --verbose` prints the details to attach.
```

The `.wj` span is the best location the source map has. The backend code and message appear under `--verbose` and in
the `backend` member of the JSON form. Every `WJ0099` and every `rustc_mapped` diagnostic is a front-end coverage gap
in the sense of ADR-0005 and is counted (gates G1 and G3). The direction of travel is that the front end reports the
error itself and the row is deleted.

### 4. Run-time errors

A run-time failure is a diagnostic. It has a code, Windjammer wording and a `.wj` location, and it reads the same
whether the program was interpreted or compiled.

```
error[WJ0174]: index out of bounds: the list has 3 elements and the index is 5
 --> p.wj:3:5
 3 |     scores[which]
   |     ^^^^^^^^^^^^^
called from:
  0: `pick` at p.wj:3:5
  1: `main` at p.wj:9:21
locals in `pick`:
  scores = [90, 85, 70]
  which = 5
```

**One table.** `src/diagnostics/runtime_errors.toml` lists every way the language defines a program can stop: the
kind id, the `WJ` code, the message template with named arguments, and the exit status. The interpreter, the Rust
runtime (`crates/windjammer-runtime`), and the Go and JavaScript runtimes all read it (the runtimes through generated
constants), so there is one wording.

| Kind | Arguments | Exit status |
|---|---|---|
| `panic` (the program called `panic(msg)`) | `message` | 101 |
| `main_returned_err` | `value` | 1 |
| `refused` (capability, limit, sandbox) | `reason` | 101 |
| `index_out_of_bounds` | `len`, `index` | 101 |
| `slice_out_of_bounds`, `slice_off_char_boundary` | `len`, `start`, `end` | 101 |
| `integer_overflow` | `operation`, `type` | 101 |
| `division_by_zero` | none | 101 |
| `expect_on_none`, `expect_on_err` | `message`, `value` | 101 |
| `assert_failed`, `assert_eq_failed`, `assert_ne_failed` | `left`, `right`, `message` | 101 |
| `unreachable_reached`, `todo_reached` | `message` | 101 |
| `shared_access_conflict` | `type` | 101 |
| `stack_exhausted` | none | 101 |
| `foreign_failure` (a Rust dependency stopped the program) | `text` | 101 |

`WJ0170` (panic), `WJ0171` (`main` returned `Err`) and `WJ0172` (refused) keep their numbers. The other kinds get
the next free codes when the table lands, so `wj explain` can teach each one. Exit statuses are Windjammer's rule,
written in the specification; they are unchanged from today.

**Head and detail.** The first two lines (`error[CODE]: message` and ` --> file:line:col`) are the head. The head is
identical in interpreted and compiled runs and is what the drift gate compares. Everything after it is detail: the
source excerpt, the frames and the bindings of ADR-0036, which the interpreter prints and a compiled binary prints as
far as it can (the excerpt when the source file is readable; no bindings). ADR-0036's secret redaction, `--no-locals`
and `--error-format json` are unchanged; the JSON report gains `kind` and the named arguments.

**Interpreter.** `src/interpreter/error.rs` raises a kind with arguments instead of a sentence, and renders through
the table. `src/error/runtime_text.rs` stops classifying messages by their text; the kind is the classification.

**Compiled programs.** Two mechanisms make the compiled report match, both by declaration:

1. *The runtime owns the failing operations.* For each operation in the table, generated Rust calls a function in
   `windjammer_runtime::failure` that performs the check and, on the cold path, raises a typed payload
   (`Failure { kind, args }`). Indexing, slicing, checked `int` arithmetic, division, `expect`, `panic`, the assert
   family, `unreachable` and `todo` go through it. The check is the one Rust would have made, in the same place, so
   the cost on the successful path is unchanged; the benchmark guard that covers ADR-0036 measures it.
2. *A failure hook prints the report.* Generated `main` installs `windjammer_runtime::failure::install`. The hook
   reads the typed payload for kind and arguments, and maps the failure's location to a `.wj` span through a site
   table that the code generator embeds in the binary from its source map (one entry per failing site). It prints
   the head, then the detail it has, and exits with the table's status.

A failure that reaches the hook without a typed payload did not come from a Windjammer operation. It is reported as
`foreign_failure`, with the foreign text quoted as data and the innermost `.wj` call site the table knows. The hook
never interprets that text.

A spawned task's failure is reported the same way, with one extra line (`in a spawned task`). The words `thread` and
`panicked` do not appear. The Rust backtrace remains available to compiler developers through `RUST_BACKTRACE`; it is
printed after the Windjammer report and is not part of the contract.

Go and JavaScript runtimes implement the same two pieces (checked operations that raise a kind; a top-level handler
that prints the head), so ADR-0007's conformance covers failed runs as well as successful ones.

## Coverage and migration plan

Each stage is mergeable on its own and leaves the gates green.

| Stage | Work | Result |
|---|---|---|
| D1 | The rendering rule: rustc codes leave human output and `wj explain`; `backend` member and `--verbose` line; message-hygiene test (G5) with a shrink-only ledger of current violations | no rustc code in anything a user reads |
| D2 | `backend_map.toml` with today's translations as rows; source map records node kinds; lookup by `(backend_code, site)`; message arguments from the checker; text tests deleted from `rustc_text.rs` as each row moves (G2) | mapping by declaration |
| D3 | `WJ0099` wording and the `--verbose` detail; unmapped count ledger (G3) | one internal error |
| R1 | `runtime_errors.toml`; the interpreter raises kinds; new head; goldens regenerated; drift normaliser compares the new head | Windjammer wording when interpreted |
| R2 | `windjammer_runtime::failure` (typed payload, hook, site table); code generation routes each table operation through it, one kind per change, each with its G6 row | the same head when compiled |
| R3 | Go and JavaScript runtimes follow the table; failed-run conformance cases | the same head on every backend |
| D4 | Drain: each `rustc_mapped` row becomes a front-end check in `wj check` (the ADR-0005 direction) and its row is deleted; ordered by how often the corpus hits it | the table shrinks toward empty |
| D5 | `docs/DIAGNOSTICS.md`, the generated error reference, the book's error chapters and the agent sheet regenerated from the registry and the two tables | one description |

## Gates

Every gate is a ratchet or an exact check, and each names the mutation that must make it fail. A gate that has not
been seen to fail does not count.

| # | Gate | Rule | Mutation that must fail it |
|---|---|---|---|
| G1 | User-visible backend codes: the number of distinct rustc codes named in string literals under `src/` and `crates/`, outside `backend_map.toml` and its loader | shrink-only ledger in `tests/ledgers/`; a value above the measured count fails too, so the file states the truth; starts at the measured count (at most 62), target 0 | add `"E0308"` to a message in the analyzer |
| G2 | Text-match ledger: calls that test or cut backend or run-time message text (`contains`, `starts_with`, `find`, `between`) in `src/diagnostics/rustc_text.rs`, `src/error/runtime_text.rs` and `src/error_mapper.rs` | shrink-only, starts at the measured count, target 0; the architecture test then forbids the pattern in `src/diagnostics/` | add `msg.contains("mismatched")` to choose a code |
| G3 | Unmapped errors: `WJ0099` diagnostics over the recorded failure corpus (`tests/diag_hints_corpus.rs`, `tests/diagnostics/cases`) | shrink-only | delete one row of `backend_map.toml` |
| G4 | Fact gaps: mapped diagnostics rendered without a declared `needs` value, over the same corpus | shrink-only | make the checker return no type for a call argument |
| G5 | Message hygiene: for every registered code, lint and run-time kind, the primary message, help, fix text and `wj explain` body match none of `\bRust\b`, `rustc`, `cargo`, `\bcrate\b`, `lifetime`, `borrow checker`, `E0\d{3}`, `thread '`, `panicked`; the same patterns over every human-format golden in `tests/diagnostics_oracle/` | exact, with a shrink-only allowlist during D1 | put "as in Rust" in a help line |
| G6 | Run-time parity: for every row of `runtime_errors.toml`, a spec case run interpreted and compiled (and on Go and JavaScript where the target supports the program): the stderr head and the exit status are byte-identical, and the `.wj` location is the failing expression | exact; a table row without a case fails | change the wording in one runtime; drop one site from the embedded site table; map a site to the line of the enclosing function |
| G7 | Table integrity: every `code` in both tables is registered; every registered `rustc_mapped` code has a row; every row has a fixture that reaches it through the real backend (run where the backend toolchain is installed) | exact | point a row at an unregistered code |
| G8 | Foreign failures stay data: a dependency that panics with text resembling a Windjammer report (`error[WJ0174]: ...`) is printed as `foreign_failure` with the text quoted | exact | let the hook print an untyped payload as the head |
| G9 | Successful-path cost: the benchmark guard for indexing, arithmetic and `expect` in compiled programs before and after R2 | no measurable change | add an allocation to a checked operation |

G1 is the headline number. It is reported next to the front-end coverage figures in `docs/DIAGNOSTICS.md`.

## Options considered

### A. Keep translating by message text, add more patterns
Cheapest today. Every rustc release can change what users read, tests pin Rust's sentences instead of Windjammer's,
and the approach cannot serve Go or JavaScript. Rejected.

### B. Show both codes (`WJ0003 (rustc E0308)`) in human output
Helps a reader who already knows Rust and teaches every other reader a second vocabulary they do not need. The
structured `backend` member gives tools and compiler developers the same information. Rejected for human output.

### C. Parse the panic text in a hook, without changing code generation
Small change, and it would match Rust's messages by pattern at run time, in every user's binary. The same objection
as A, with a worse failure mode: a mismatch is found by a user during a crash. Rejected in favour of typed payloads.

### D. Mapping and failures by declaration (this ADR)
More work in the source map and the runtime. The wording is ours, it is the same in every mode, and each rule has a
gate.

## Consequences

- `rust_codes` leaves the user-facing registry; the relation lives in `backend_map.toml`.
- `src/diagnostics/rustc_text.rs` shrinks to rendering table rows; `src/error/runtime_text.rs` loses its text
  classifier.
- The source map records node kinds, and the Rust backend embeds a site table in every binary (a few bytes per
  failing site).
- `windjammer-runtime` gains a `failure` module, and generated `main` installs its hook.
- Human-format goldens, the drift corpus heads and the documentation of run-time failures are regenerated once, at R1.
- ADR-0036 sections 1 and 3 are amended: the head is Windjammer's, and compiled runs print it too. Its bindings,
  redaction and JSON rules stand.
- ADR-0005's open question is settled as option C with a fixed contract and a counted path to option A.
- Forbidden from then on: choosing a diagnostic from backend message text; a rustc code in human output; a run-time
  failure without a row in the run-time table.

## Open questions

1. Accept one code per run-time kind (new codes after `WJ0172`), or keep `WJ0170` for all of them with a `kind` field?
   This ADR recommends one code per kind, so `wj explain` teaches each failure.
2. Accept that `wj explain E0308` answers with a pointer to Windjammer codes and a non-zero exit status?
