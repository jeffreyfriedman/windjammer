# Reference pages

The pages `cli.md`, `keywords.md`, `intrinsics.md`, `errors.md`, `targets.md` and `stdlib.md` in this directory are generated from the
compiler's own tables (clap definitions, the lexer, the intrinsics list, the diagnostics registries, the conformance support matrix and `std/`).
They are built, not committed, so two pull requests never conflict on them and they cannot drift from the code.

Where to read them:

* On the published site: `/reference/` (and `/llms.txt`, `/llms-full.txt` at the site root), built by the `book.yml` workflow on every push to `main`.
* In a checkout: run `scripts/docs_gen.sh --build` (or `cargo run --release --bin wj-docs -- build`). The pages appear in this directory, ignored by git.
* The book's reference chapter (`docs/book/src/reference/`) is built by the same command, and `mdbook build docs/book` renders it.

To change a page, change its source: the table in `docs/CONTRIBUTING-docs.md` lists the generator and the source file for each page.
This `README.md` is the only hand-written file allowed here; the `gen` check fails any other.
