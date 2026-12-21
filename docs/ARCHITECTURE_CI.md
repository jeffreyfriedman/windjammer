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
| `... allow-list ... higher than reality` | an improvement landed; the baseline must shrink | run `scripts/update-architecture-baselines.sh` and commit |
| `docs/generated/deps.* is stale` | import edges changed | run `scripts/update-architecture-baselines.sh` and commit |
| `MODULE.md problems` / `missing from docs/MODULE_MAP.toml` | new module without docs or map entry | add `MODULE.md` (<= 60 lines, required headings) and a map entry |
| `[name_matches]`, `[match_arm_names]`, `[fallback_legacy]` heuristic surface grew (`tests/heuristic_surface_test.rs`) | a decider in `codegen`/`analyzer`/`ir`/`typing`/`type_inference` matches a name literal, matches names in a `match` arm, or adds a `*fallback*`/`*legacy*` path | decide from a declaration, a parsed type or a solver fact (`docs/spec/convergence-burndown.md`, "Heuristic surface") |
| `heuristic surface shrank` / `must contain the current totals` | a deletion landed | run `cargo test --test all heuristic_surface_test::regenerate_heuristic_baseline -- --ignored`, copy the printed totals line into the burndown doc, commit |

## Local workflow

- Check: `cargo test --release --test all architecture`
- After shrinking a number: `scripts/update-architecture-baselines.sh` (never raises a baseline; it refuses and prints the offender).
- Heuristic surface: `cargo test --release --test all heuristic_surface_test` (baseline `docs/heuristic-allowlist.toml`).
- Baselines: `docs/architecture-allowlist.toml`; contracts: `docs/MODULE_MAP.toml`; graph: `deps.md`, `deps.dot`, built on demand by `scripts/docs_gen.sh --out` into `target/docs-gen/` (not committed).
