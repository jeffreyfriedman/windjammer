---
status: proposed
last_verified: 6b7b8818
---
# A test that skips a file it named fails (`wj test --interpret`)

## The trap

`wj test --interpret` runs a test from the package directory, as the compiled run does. Older interpreters ran it from
where `wj` was invoked, so a test that read a repo-relative fixture (`tests/fixtures/a.json`) from a package one level
down (`scripts/`) now finds nothing. The read returns `Err(No such file)`. Test code that guards on the result (`let
text = fs::read_to_string(p).unwrap_or("")`, then `if text == "" { return }`) then passes without checking anything.
A change of the working directory turned a whole suite into a set of silent skips, and nothing said so.

## The rule

Under `wj test --interpret`, a test that would pass fails when it tried to read a file that was not there, unless it asked
about that file first.

- **A read:** `fs::read_to_string`, `fs::read`, `fs::read_bytes` ending in "not found".
- **A declared probe:** `fs::exists(p)` or `fs::is_file(p)` of the same file (same path after resolving it against the
  working directory and folding `.` and `..`). A test that checks `fs::exists(p)` has said the file is optional, and its
  missing read stays an ordinary `Err`. This is how a test of "what happens when the file is missing" says so.
- **The test's own files:** a read under the test's scratch directory or the system temp directory is never flagged: the
  test makes those files itself.
- **The message** names the path as written, the working directory it was resolved against, and where it resolved:

      the test read a file that does not exist: `../tests/fixtures/a.json`
        = resolved against the working directory `/repo/scripts` as `/repo/tests/fixtures/a.json`
        = help: a test must not pass by skipping a file it named: create the file, fix the path, or, if its absence is the case under test, ask `fs::exists("../tests/fixtures/a.json")` first

- A test that already failed reports its own failure; the missing read only turns a pass into a failure.

## Where the decision is made

At the builtin that failed, not at the call site: `fs::read_to_string` (`builtins/std_fns.rs`), `fs::read`
(`builtins/std_sys.rs`) and `fs::read_bytes` (`builtins/std_runtime_gaps.rs`) call `Interpreter::note_read_failed`;
`fs::exists` and `fs::is_file` call `note_probe`. Both live in `read_watch.rs`, which holds the per-test state (one
`Interpreter` per test, so nothing is shared). `runner.rs::run_one_test` starts the watch and, when `run_test` returns
`Ok`, asks `missing_read_failure`. Every engine reaches the same builtins, so there is one rule, not one per engine.

## Why a runtime error and not a prediction

The owner's rule is that interpreter predictions warn and never refuse: before the run, the interpreter guesses (a
preflight reads the source and says "this will not work"), and a wrong guess must not stop a program that would have run.
This is not a guess. The file was read, it was missing, and the test is about to report success on the strength of a
check that never ran. The failure is of the test, after it ran, on a fact the run observed; nothing is refused up
front, and a program that never reads a missing file is untouched. The optional case is decided by declaration (the
test asked about the file), not by looking at how the `Err` is used.

## What it does not do

- `wj run` is untouched: only tests watch their reads.
- Reads through a capability handle (`CapFs`) are not watched.
- A missing file read inside library code under test is flagged the same as one in the test file: the test did not
  probe it. A test of code that reads an optional file probes it first, or points the code at its scratch directory.
- Writes, `read_dir` and `metadata` are not part of the rule.

## Tests

- `read_watch.rs` unit tests: the violation names path and working directory; a probe excuses the same file however it is
  spelled and no other; the test's own scratch is exempt, by path component.
- `tests/interpret_missing_named_read_test.rs`: a missing read of a named file fails the test and the message names path
  and directory; control: the same read after `fs::exists` passes; control: a file that is there passes; control: a
  missing read under the temp directory passes.
