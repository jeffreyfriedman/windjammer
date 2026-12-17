# Architecture fitness in CI

The fitness tests live in `tests/architecture.rs` (helpers: `tests/common/arch_scan.rs`) and run as part of
`cargo test --release --test all`. They need no extra tooling, so the main test job already covers them. A
dedicated fast job gives earlier feedback and a clearer failure message.

## Step to add to `.github/workflows/` (owned by another agent; not edited here)

```yaml
  architecture:
    name: Architecture fitness
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - name: Architecture ratchets, MODULE.md and generated graph freshness
        run: cargo test --release --test all architecture
```

The filter `architecture` matches every test in `tests/architecture.rs` and the scanner unit tests.

## What fails the job

| Failure | Meaning | Fix |
|---|---|---|
| `[forbidden_edges] ... regression` | a module imports a module its layer may not use | move the shared item down a layer |
| `[long_functions]` / `[long_files]` regression | a function > 300 lines or file > 2000 lines grew, or a new one appeared | extract named steps / split the file |
| `[env_var_reads]`, `[thread_local]`, `[static_state]` regression | new hidden state or ambient configuration | pass config / session explicitly |
| `[allow_dead_code]`, `[crate_level_allow_dead_code]`, `[get_signature_calls]` regression | count went up | delete the dead code / resolve identities once |
| `ratchet note: can tighten: ...` | an improvement landed; the ceiling is above reality. A NOTE, never a failure | optional: run `scripts/ratchet-tighten.sh` and commit |
| `ceiling ... above the merge-base` / `... rose above the merge-base` | a PR raised a ceiling, or used slack an earlier improvement left | fix the code; to raise on purpose add `# ratchet-raise <value>: <reason>` above the row |
| `docs/generated/deps.* is stale` | import edges changed | run `scripts/update-architecture-baselines.sh` and commit |
| `MODULE.md problems` / `missing from docs/MODULE_MAP.toml` | new module without docs or map entry | add `MODULE.md` (<= 60 lines, required headings) and a map entry |
| `[name_matches]`, `[match_arm_names]`, `[fallback_legacy]` heuristic surface grew (`tests/heuristic_surface_test.rs`) | a decider in `codegen`/`analyzer`/`ir`/`typing`/`type_inference` matches a name literal, matches names in a `match` arm, or adds a `*fallback*`/`*legacy*` path | decide from a declaration, a parsed type or a solver fact (`docs/spec/convergence-burndown.md`, "Heuristic surface") |

## Local workflow

- Check: `cargo test --release --test all architecture`
- After shrinking a number: `scripts/ratchet-tighten.sh` lowers every ceiling to the measurement (it never raises one). `scripts/update-architecture-baselines.sh` does the architecture file alone.
- Heuristic surface: `cargo test --release --test all heuristic_surface_test` (baseline `docs/heuristic-allowlist.toml`).
- Baselines: `docs/architecture-allowlist.toml`; contracts: `docs/MODULE_MAP.toml`; graph: `deps.md`, `deps.dot`, built on demand by `scripts/docs_gen.sh --out` into `target/docs-gen/` (not committed).

## Ratchets are inequalities

Design: `[consumer]/design/generated-files-out-of-git.md`, step 3. Ceiling files stay in git; the gate asks `measured <= ceiling` and nothing else. Being below a ceiling prints a `can tighten` note and never fails a PR.

- **Guard.** With `WJ_RATCHET_BASE=<merge-base sha>` (exported by `scripts/lib/ratchet-base.sh`, which `scripts/merge_gate.sh` sources) each ceiling file is compared row by row with `git show <base>:<path>`, and each family's measurement at HEAD is compared with its measurement at the base (`git archive` into a scratch tree). A row may not rise above its base value, and measured may not rise above the base measurement, so slack left by an improvement cannot be reused. Without the variable the guards print `ratchet note: no merge-base` and the ceiling files alone gate. Code: `tests/common/ratchet.rs`, `tests/ratchet_guard_test.rs`.
- **Raising on purpose.** Put `# ratchet-raise <value>: <reason>` on the line above the row. The marker must be new relative to the base and its value must cover the row.
- **Lowering.** Only `scripts/ratchet-tighten.sh` (or a hand edit that lowers a number or deletes a row; the guard rejects only rises). `--check` runs the guards.
- **Format.** One row per key, a blank line between rows, so two PRs lowering neighboring rows merge without a conflict (the same row still conflicts). `ratchet_guard_test::ceiling_files_separate_rows_with_a_blank_line` enforces it.
- **Scalar ratchets** use `ratchet::assert_ratchet(name, actual, ceiling, offenders)`: one message shape, the ratchet named, the offenders printed, and a ceiling of 0 cannot trip `clippy::absurd_extreme_comparisons`.
- **Coverage.** Measured-vs-base guards: architecture, bare-name, location, heuristic, test-isolation, reachability, tmp. Set-style files (public-hygiene, the agent-index ledger) get the ceiling-file raise guard only. Not in this step: check-vs-build differential, codegen determinism, convergence goldens (they keep their own `*_BLESS` flows).
