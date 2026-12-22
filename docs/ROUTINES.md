# Routines

## Weekly

1. **Verification flow on the quiet machine.** Build the integration head, run the full suite, the library-build meter, the
   engine transpile, the pilot-7 reference check, the ecosystem sweep, `cargo fmt --check` and the docs check; write each
   result to `results/<name>.json` (contract and key names: [results/README.md](../results/README.md)).
2. **Release scorecard.** Regenerate and commit the page and its JSON, then check the committed copy:

   ```
   wj run --interpret scripts/wj/release_scorecard.wj -- --write
   wj run --interpret scripts/wj/release_scorecard.wj -- --check-committed
   ```

   [docs/RELEASE_SCORECARD.md](RELEASE_SCORECARD.md) reports every criterion of the fixed definition as GREEN, AMBER or RED
   with its current number; missing or stale result files show as such. "Is it feature complete?" is answered by that page.
   The book rows run `wj-docs gen --out` themselves; build it first (`cargo build --release --bin wj-docs`) or point
   `WJ_DOCS` at one, or those two rows show MISSING.
3. Report the green, amber and red counts and the criteria that moved since last week.

On demand: run the same command at any time. `-- --check` (the PR gate in `scripts/merge_gate.sh`) renders a fresh page and
JSON into a scratch directory and fails only when the generator is broken; it takes only the hand-written text from the
committed page and replaces both generated regions, so the committed numbers and age cannot fail a PR and a PR never
regenerates it. `-- --check-committed` fails when the committed page or JSON no longer matches the script's definition or is
more than 14 days old: the weekly routine and the merge train run it after `--write`. `-- --selftest` proves every
criterion can turn RED.

## Merge train

Generated files are not committed (`tools/docs_truth/genfiles.rs`, `PUBLISHED`; `wj agent-index` output), so a PR never
regenerates one. The one generated file kept in git, the release scorecard, is refreshed by the train: on the `train/N`
branch, after the last PR is merged in, run `-- --write` and commit the result as the train's last commit when it changed,
then verify the train head with `scripts/merge_gate.sh --train` (with `--full` on the suite machine). `--train` adds the
`-- --check-committed` step, so a scorecard the train did not refresh, or one older than 14 days, fails the train's gate.
