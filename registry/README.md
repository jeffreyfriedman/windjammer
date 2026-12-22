# Registries: one file per entry

Every list that many changes add to is a directory with one file per entry, so adding a diagnostic code, a promise, an
acceptance case, a changelog entry or a std method name creates a file and edits no shared list. Two branches that each
add an entry never touch the same lines, and the file name is the entry's id, so two branches that add the same id
collide on one path (a merge conflict, never a silent duplicate).

| Registry | One file per | File name | Read by |
|---|---|---|---|
| `registry/diagnostics/` | diagnostic code | `<CODE>.rs` (`WJ0003.rs`, `W0007.rs`): one `CodeInfo { .. }` expression | `build.rs`, which `include!`s every entry into `diagnostics::codes::CODES` (the compiler type-checks each) |
| `registry/promises/` | promise | `<slug of id>.toml`: one `[[promise]]` table | `tests/promise_registry_test.rs`, `wj-docs` (book coverage, CLI guarantees page); the `max_pending` ratchet stays in `docs/promises.toml` |
| `tests/promises/<group>/` | acceptance case | `<slug of name>.toml`: one `[[case]]` table; the group's notes in its `README.md` | `tests/promise_registry_test.rs` |
| `registry/changelog/<section>/` | unreleased changelog entry | `<slug>.md`: one `- ` bullet; `<section>` is `added`, `changed`, `deprecated`, `removed`, `fixed` or `security` | `wj-docs changelog` (prints the `## [Unreleased]` section; `--release VERSION DATE` writes it into `CHANGELOG.md`) |
| `registry/std_methods/` | method name of the built-in surface | the name itself, an empty file | `build.rs`, into `stdlib_surface::known_methods::KNOWN_METHODS` |

The slug of an id is its lowercase ASCII letters and digits, every other run of characters one `-`, at most 80
characters (`wj run --error-format` is `wj-run-error-format`); `build_support/fragments.rs` defines it. Entries are
read in file-name (byte) order; a changelog entry may start with a number (`014-...`) to keep its place.

One loader, `build_support/fragments.rs`, reads all of them (build.rs, `wj-docs` and the tests share it). It refuses
anything but entry files: a subdirectory or a loose file where none belongs, a name outside `A-Z a-z 0-9 _ -`, a
Windows device name (`con`, `nul`, ...), and two names that differ only in case. `tests/registry_fragments_test.rs`
also checks that every entry's id matches its file name, that ids are unique, that no `.gitignore` rule hides an entry
(`git add` would skip it without a word), and that the retired shared lists (the code tables that were in Rust sources
under `src/`, `[[promise]]` tables in `docs/promises.toml`, `tests/promises/*.toml`, bullets under `## [Unreleased]`
in `CHANGELOG.md`, the method array in `src/stdlib_surface/known_methods.rs`) stay retired. Every problem names its
file relative to the repository root with forward slashes, on every OS.

A branch started before these registries existed (or a base that still adds to the old lists) is merged with one more command:

```sh
git merge <base>                        # stops on conflicts in the old lists
wj run scripts/wj/registry_split.wj     # from the repository root
git commit
```

The script carries every entry the branch added, changed or deleted in an old list to the entry's own file (a three-way merge
when the base has that file too), then takes the base's side of the lists and stages the result. It exits 1 while a retired list
still holds an entry or one needs a decision, with a `LEFT` line that names the file and says what to do: a code written only in
one of the second code tables, an entry both sides changed, an edit outside the entries. Do it and run the script
again. `tests/registry_split_script_test.rs` runs it on scratch repositories.

The entry is all a new code needs: `wj explain` (by code or by any of its `rust_codes`), `wj docs`, `errors.json` and
the MCP server all read `registry/diagnostics/`, and `tests/diagnostics_suite.rs` fails when a code named in `src/` has no
entry or `wj docs` does not find it. Once the code has a promise, `registry/promises/code-<code>.toml`, the generated
code pages (`docs/reference/errors.md` and `docs/book/src/reference/diagnostic-codes.md`) list it too.

Not here, on purpose: shrink-only ratchet lists such as `tests/golden/rustc_rejects.txt` only lose lines, so they never
conflict on additions.
