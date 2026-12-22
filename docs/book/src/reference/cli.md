<!-- GENERATED FILE - DO NOT EDIT. Generator: `cli` (scripts/docs_gen.sh, tools/docs_truth/). Checked by `cargo test --test all docs_truth`. -->

# `wj` command-line reference

Generated from the clap definitions in `src/bin/wj_cli_args.rs`.

## Commands

| Command | What it does |
|---|---|
| `wj new` | Create a new Windjammer project |
| `wj build` | Build a Windjammer project |
| `wj run` | Run a Windjammer program: interpreted by default (instant start), compiled when it needs to be |
| `wj repl` | Start the Windjammerscript REPL (interactive interpreter): a persistent session whose input continues on the next line until it parses, with `:history` and `!N` to recall inputs; it warns when the compiled build would reject an input and runs it anyway |
| `wj eval` | Evaluate Windjammer and print the result: `wj eval 'strings.to_upper("hi")'`, `wj eval 'let x = 6; x * 7'`. A `;` or newline inside a string or a block does not split the input. The common std modules are imported (strings, math, json, time, fs, env, HashMap, HashSet); runs interpreted |
| `wj mcp` | MCP tools as typed Windjammer: bindings for code mode (ADR-0021) |
| `wj mcp bind` | Generate a typed Windjammer module for the tools of an MCP server: one function per tool, structs for its arguments and results |
| `wj test` | Run tests |
| `wj replay` | Step through a recorded (`wj run --record LOG`) or simulated run deterministically: breakpoints, stepping, going back, and the values of bindings at any step, from a script of commands (ADR-0035) |
| `wj reduce` | Shrink a failing project to a minimal, anonymized reproduction (delta debugging) |
| `wj fmt` | Format Windjammer code |
| `wj fix` | Migrate deprecated surface syntax (`println!`, `vec![]`, `format!`, ...) to Windjammer forms and add the `mut` of changed locals (WJ0051) |
| `wj lint` | Run Rust leakage linter on .wj files (W0001-W0004) |
| `wj check` | Type check without building |
| `wj add` | Add a dependency to wj.toml |
| `wj lock` | Resolve dependencies and write or verify wj.lock (exact revisions and content hashes) |
| `wj lock update` | Re-resolve every path and git dependency, in dependency order, and write wj.lock |
| `wj lock check` | Verify that wj.lock matches the manifests and dependency contents; exit 1 when it does not |
| `wj remove` | Remove a dependency from wj.toml |
| `wj update` | Update Windjammer to the latest version |
| `wj stats` | Show error statistics |
| `wj errors` | Browse the diagnostics of a file or project (summary by code, filterable) |
| `wj docs` | Search the offline docs index (stdlib signatures, built-in methods, idioms, verified examples, error codes); with no query, generate error documentation |
| `wj explain-ownership` | Explain inferred ownership, clones and numeric widths for a file (rule IDs and use sites) |
| `wj explain-effects` | Explain the effects (files, network, environment, processes, time, randomness, FFI) each function performs |
| `wj economics` | Report the economic dimensions of a file (docs/economics/DEFINITION.md); today the source dimension |
| `wj optimize` | Show what the post-codegen optimizer changes in a file's emitted Rust, with each pass's soundness argument |
| `wj caps` | What the project's dependencies are known to do (per-package capabilities and the lock file) |
| `wj rust-surface` | Generate the signature surface of a Rust crate dependency (ADR-0026) from its source |
| `wj explain` | Explain an error code |
| `wj agent-index` | Generate agent index artifacts for MCP (errors, stdlib, spec JSON) |
| `wj shader-compile` | Compile .wjsl shader to WGSL (with type checking) |
| `wj validate-wjsl` | Validate WJSL shader files (transpile to WGSL and check for errors) |
| `wj eject` | Eject to a standalone Cargo project (the `wj build` output plus vendored path dependencies) |
| `wj clean` | Clean build artifacts and stale temp files |
| `wj cache` | Manage the shared Cargo target cache (outside application repos) |
| `wj cache path` | Print the shared (or --verify) Cargo target directory |
| `wj cache status` | Show cache sizes and free disk |
| `wj cache prune` | Reclaim space (old incremental; aggressive when disk is low) |
| `wj cache warm` | Pre-build the runtime for programs that use no network/async code (first compiled build becomes warm) |
| `wj cache setup` | Write env.sh / env.ps1 for bare `cargo` invocations |
| `wj version` | Show this wj's identity: version, commit, commit date, dirty flag, build profile, build date |
| `wj doctor` | Find every wj on PATH, flag stale or conflicting builds and a missing shared cache, and print the fixes (exit 1 on problems) |
| `wj install-dev` | Atomically install this wj (or --from another build) to ~/.cargo/bin/wj, keeping a timestamped backup |
| `wj self-install` | Install wj and plugins to ~/.wj/bin/ and ensure PATH |

## `wj new`

Create a new Windjammer project

```text
Usage: wj new [OPTIONS] <NAME>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<NAME>` | NAME |  | Project name |
| `-t`, `--template` | TEMPLATE | cli | Project template (cli, web, lib, wasm) |

## `wj build`

Build a Windjammer project

```text
Usage: wj build [OPTIONS] <FILE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | FILE |  | Path to .wj file or directory |
| `-o`, `--output` | DIR |  | Output directory (default: ./build) |
| `-r`, `--release` | RELEASE |  | Build in release mode |
| `--unchecked-arithmetic` | UNCHECKED_ARITHMETIC |  | Let integer arithmetic wrap on overflow in release builds (default: it panics, as in debug builds and the interpreter). Same as `[build] overflow_checks = false` in wj.toml |
| `-t`, `--target` | TARGET | rust | Target platform (rust, javascript, wasm) |
| `--defer-drop` | MODE | auto | Defer drop optimization mode (auto, always, never) |
| `--defer-drop-threshold` | BYTES |  | Defer drop threshold in bytes (default: 102400 = 100KB) |
| `--tree-shake` | TREE_SHAKE |  | Enable tree shaking (dead code elimination) |
| `--source-maps` | SOURCE_MAPS |  | Generate source maps |
| `--check` | CHECK |  | Run cargo build after transpilation and show errors |
| `--raw-errors` | RAW_ERRORS |  | Show raw Rust errors instead of translated Windjammer errors |
| `--fix` | FIX |  | Automatically apply fixes for fixable errors |
| `-v`, `--verbose` | VERBOSE |  | Show verbose error output (includes all notes and suggestions) |
| `-q`, `--quiet` | QUIET |  | Show only error count (suppress detailed output) |
| `--filter-file` | PATH |  | Filter errors by file path |
| `--filter-type` | TYPE |  | Filter errors by type (error, warning) |
| `--library` | LIBRARY |  | Library mode: exclude test main() functions from output |
| `--module-file` | MODULE_FILE |  | Auto-generate mod.rs with pub mod declarations and re-exports |
| `--no-cargo` | NO_CARGO |  | Skip cargo build after transpilation (transpile only) |
| `--no-lint` | NO_LINT |  | Disable Rust leakage linter warnings (style, .unwrap(), .iter(), etc.) |
| `--no-generate-cargo-toml` | NO_GENERATE_CARGO_TOML |  | Skip Cargo.toml generation (use project-maintained manifest) |
| `--metadata` | NAME=PATH |  | External crate metadata for cross-crate type inference (NAME=PATH, repeatable) |
| `--json` | JSON |  | Output diagnostics as machine-readable JSON (for agent/IDE consumption) |
| `--ir-shadow-validate` | IR_SHADOW_VALIDATE |  | Run IR shadow validation (compare solver results against legacy analyzer). Discrepancies are reported as errors instead of warnings (CI gate) |
| `--mem-report` | MEM_REPORT |  | Print resident memory (current and peak MiB) at each build phase to stderr as `[wj-mem]` lines |
| `--locked` | LOCKED |  | Fail when wj.lock is missing or no longer matches the dependencies (CI and release builds) |

## `wj run`

Run a Windjammer program: interpreted by default (instant start), compiled when it needs to be

```text
Usage: wj run [OPTIONS] [PATH [ARGS]...]...
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH_AND_ARGS>` | PATH [ARGS]... |  | A .wj file, a directory, or `-` (the program read from stdin) (omitted: the project containing the current directory, wj.toml), then the program's arguments. Everything after PATH belongs to the program, flags included (`wj run tool.wj --release`); wj's own flags go before PATH |
| `--bin` | NAME |  | Binary to run (`[[bin]]` in wj.toml, cmd/<NAME>/main.wj or src/bin/<NAME>.wj) |
| `-t`, `--target` | TARGET | rust | Target platform (rust, javascript, wasm); non-rust targets always compile |
| `--interpret` | INTERPRET |  | Interpreter only: never fall back to the compiled path (exit 2 on an unsupported feature) |
| `--compiled` | COMPILED |  | Transpile to Rust and run with cargo (the release path), skipping the interpreter |
| `--release` | RELEASE |  | Like --compiled, with optimizations |
| `--watch` | WATCH |  | Re-run on every source change (restarts long-running programs) |
| `--stdin-file` | FILE |  | Read standard input from this file (a plain way to give input without a shell pipe, quoting or `printf`) |
| `--stdin-text` | TEXT |  | The program's standard input, as one shell-safe argument with C escapes (`\n` `\t` `\\` `\'` `\"` `\xNN` `\NNN` `\u{...}`); write a literal `=` `$` `<` `>` as `\x3d` `\x24` `\x3c` `\x3e`. Interpreted and compiled runs get the same bytes; not with --stdin-file. Repeat it to run the program once per input, in order: each run's output sits between `=== input N ===` and `=== input N: exit status K ===`, a last line lists every status, and wj exits with the first non-zero one; `--compiled` builds once. One value prints no headers |
| `--verify` | VERIFY |  | Interpret, then build compiled and, when the program only reads stdin and writes to the console, run the compiled program again and compare its output and exit status (ADR-0033). Reports on stderr. The interpreted output streams as the program prints. Stdin is read once for both runs; when no input arrives within 2 s it is taken as empty. When the two runs agree it prints `wj verify: OK` (with the program's own exit status) and exits 0, whatever that status is; a difference or a failed build exits non-zero |
| `--fix` | FIX |  | Apply every machine-applicable fix `wj check` reports (such as `.collect()` on an iterator used as a list, WJ0035) to the sources, then run the result |
| `--error-format` | FORMAT |  | How diagnostics and failed runs report on stderr: `human` (default); `agent`, one compact line per diagnostic (location, code, message, first help, fixes) for tools and coding agents; or `json` (interpreted runs: one last line in the diagnostics schema with `stack` and `locals`, ADR-0036). Program stdout and the exit status do not change. `WJ_ERROR_FORMAT` sets the default for every command |
| `--speculate` | SPECULATE |  | Interpreted runs: also start a compiled build of the same content in the background (lowest priority, offline, one at a time, skipped on a busy machine); the next interpreted run reports a failed build (ADR-0033) |
| `--hot` | HOT |  | Interpret and apply edits to function bodies while the program runs, keeping its state (preview, ADR-0021) |
| `--sched-seed` | N | 0 | Interpreted runs: thread schedule seed (0 = FIFO run-to-block; N explores another reproducible interleaving at every synchronization point) |
| `--hash-seed` | N | 0 | Interpreted runs: perturb HashMap/HashSet iteration order (0 = key order; N = a reproducible shuffle) to expose programs that depend on Rust's unspecified hash order (ADR-0021 D6) |
| `--engine` | ENGINE | resolved | Interpreted runs: `resolved` (default: compiled closures, ADR-0020; functions outside its subset run in the tree walker) or `walker` (the tree walker only, the reference semantics) |
| `--no-jit` | NO_JIT |  | Interpreted runs: do not compile hot integer functions to machine code (ADR-0020; the same as `WJ_JIT=0`); they run in the resolved engine's closures |
| `--jit` | on\|off | on | Interpreted runs: `on` (default) or `off`: machine code for hot integer functions (ADR-0020) |
| `--jit-loop-hot` | N |  | Interpreted runs: closure-engine iterations before a hot loop enters machine code (testing: 0 makes every loop try at its first iteration) |
| `--jit-debug` | JIT_DEBUG |  | Interpreted runs: report on stderr which loops run as machine code and why others do not (`wj test`: the counters of the whole run, once) |
| `--for-mut-lower` | FOR_MUT_LOWER | true | Interpreted runs (resolved engine): run a writing loop (`for p in mut v`) whose body uses `p` only through field paths as an index loop over `v`'s element rows (on by default; `WJ_FOR_MUT_LOWER=0` turns it off) |
| `--jit-mutant` | NAME |  | Interpreted runs (debug builds only): leave one machine-code check out (mutation tests) |
| `--jit-inline-step` | JIT_INLINE_STEP |  | Interpreted runs (debug switch): inline a step loop's call statement into the loop's machine code, or call it natively |
| `--jit-shadow-check` | JIT_SHADOW_CHECK |  | Interpreted runs (test switch; always on in debug builds): an exit inside an inlined step call checks the callee's shadow stores against the exit's own values |
| `--gpu` | MODE | off | Interpreted runs (resolved engine): `force` runs every eligible loop through the GPU worker, each result verified against the CPU (the output is the CPU's); `off` (the default) never does |
| `--gpu-spool` | DIR |  | Interpreted runs: the GPU worker's spool directory (default: the user's cache directory) |
| `--gpu-no-default-root` | GPU_NO_DEFAULT_ROOT |  | Interpreted runs (test switch): act as if this user had no default spool root (no home directory, or the known-folder lookup failed), so the "no spool root" route is testable without changing the user's account |
| `--no-lint` | NO_LINT |  | Interpreted runs: hide the Rust-leakage lint warnings (W####, such as `.unwrap()`). Lints never stop `wj run` (they print as warnings with a `wj fix` hint; `wj build` refuses them); real compile errors still refuse it |
| `--no-locals` | NO_LOCALS |  | Interpreted runs: leave the bindings of the failing frame out of the error report (they are redacted when they look like secrets, and this drops them altogether) |
| `--pair-list` | FILE |  | Interpreted runs (internal, hidden from help): run every program listed in FILE (one path per line) under the tree walker and the resolved engine in this one process and print a JSON line per program and engine (exit status, stdout, stderr); the drift fuzz step's batch mode (ADR-0038 C4) |
| `--deterministic-time` | DETERMINISTIC_TIME |  | Interpreted runs: no real clock; time starts at a fixed instant and only `sleep` moves it |
| `--record` | FILE |  | Interpreted runs: write every effect (file, env, process, network and stdin results, real-clock readings) to FILE, a replayable log (ADR-0021) |
| `--replay` | FILE |  | Interpreted runs: re-run from an effect log written by --record: every effect is answered from the log and none is performed; seeds, arguments and the time mode come from the log (ADR-0021) |
| `--simulate` | SIMULATE |  | Interpreted runs: run in the deterministic simulated world (virtual clock, seeded random numbers and scheduler, in-memory files, no network); the run is a function of the program and `--seed` (ADR-0021) |
| `--seed` | N | 1 | With --simulate: the seed of the world |
| `--faults` | RATE | 0 | With --simulate: probability (0 to 1) that a file or network call fails |
| `--bind` | NAME=ENDPOINT |  | Interpreted runs: let `mcp::call` reach an MCP server, as NAME=ENDPOINT: `mock:FILE` (canned results) or `stdio:COMMAND ARGS` (a child process speaking MCP; it keeps the credentials). Repeatable (ADR-0021) |
| `--limits` | LIMITS |  | Interpreted runs: resource limits `fuel=N,wall=SECS,output=BYTES,calls=N,mem=MB`; exceeding one stops the run with exit status 124 |
| `--result-json` | FILE |  | Interpreted runs: write the exit status, the effects used and the resources used to FILE as JSON |
| `--journal` | DIR |  | Interpreted runs: keep the step journals of `durable fn` runs in DIR, so a crashed run resumes where it stopped (default: in memory) |
| `--crash-after` | N[:mid] |  | Interpreted runs: exit abruptly (status 137) after the N-th journaled step of a `durable fn`, or with `N:mid` after performing it but before journaling it (tests crash recovery) |
| `--allow-network` | ALLOW_NETWORK |  | Interpreted runs: allow network access, http client and server (same as `--allow net.connect=* --allow net.listen=*`) |
| `--mock-http` | FILE |  | Interpreted runs: answer http client calls from a JSON file of canned responses |
| `--sandbox` | SANDBOX |  | Interpreted runs: ignore the project's grants and start from an empty one (only time, random and console); add authority with --allow (ADR-0021) |
| `--allow` | EFFECT[=RESOURCE] |  | Interpreted runs: grant an effect, e.g. `--allow net.connect=api.example.com`, `--allow fs.read=./data/**`, `--allow env.read=HOME`, `--allow process=git` (repeatable) |
| `--caps` | MODE | enforce | Interpreted runs without a [capabilities] table: `enforce` (default) stops calls outside the project directory with exit status 126 and prints the exact fix, `warn` runs them with a warning, `off` disables the gate |
| `--defer-drop` | MODE | auto | Defer drop optimization mode (auto, always, never) |
| `--defer-drop-threshold` | BYTES |  | Defer drop threshold in bytes (default: 102400 = 100KB) |

## `wj repl`

Start the Windjammerscript REPL (interactive interpreter): a persistent session whose input continues on the next line until it parses, with `:history` and `!N` to recall inputs; it warns when the compiled build would reject an input and runs it anyway

```text
Usage: wj repl
```

## `wj eval`

Evaluate Windjammer and print the result: `wj eval 'strings.to_upper("hi")'`, `wj eval 'let x = 6; x * 7'`. A `;` or newline inside a string or a block does not split the input. The common std modules are imported (strings, math, json, time, fs, env, HashMap, HashSet); runs interpreted

```text
Usage: wj eval <CODE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<CODE>` | CODE |  | An expression, or statements separated by `;` or newlines whose last one, if an expression, is printed |

## `wj mcp`

MCP tools as typed Windjammer: bindings for code mode (ADR-0021)

```text
Usage: wj mcp <COMMAND>
```

## `wj mcp bind`

Generate a typed Windjammer module for the tools of an MCP server: one function per tool, structs for its arguments and results

```text
Usage: wj mcp bind [OPTIONS] <SERVER>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<SERVER>` | SERVER |  | Name the tools are bound under (`mcp.NAME.TOOL` is the effect of a call) |
| `--tools` | FILE |  | The server's `tools/list` result (JSON); `-` reads standard input |
| `--stdio` | COMMAND |  | Ask a live server instead: the command that starts it (arguments separated by spaces) |
| `--tool` | NAME |  | Bind only this tool (repeatable): the program's permission request is the tools it can call |
| `-o`, `--out` | FILE |  | Write the module here (default: standard output) |

## `wj test`

Run tests

```text
Usage: wj test [OPTIONS] [PATH]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | Directory or file containing tests (defaults to current directory) |
| `-f`, `--filter` | FILTER |  | Run only tests matching this pattern |
| `--nocapture` | NOCAPTURE |  | Show output from passing tests |
| `--parallel` | PARALLEL | true | Run tests in parallel (default: true) |
| `-j`, `--jobs` | N |  | Run at most N tests at once (N=1 is sequential); also caps the compiler's thread pool share. Env: WJ_TEST_JOBS (the flag wins). Default: all cores |
| `--json` | JSON |  | Output results as JSON for tooling |
| `--library` | LIBRARY | true | Compile the library under test (default when `src/` has `.wj` files) |
| `--module-file` | MODULE_FILE |  | Generate scoped `mod.rs` layout after transpile (same as `wj build --module-file`) |
| `-o`, `--output` | DIR |  | Output directory for library compile (default: temp `{lib}/`) |
| `--use-build-dir` | DIR |  | Use a pre-built outbound tree instead of recompiling the library |
| `--use-project-cargo` | USE_PROJECT_CARGO |  | Merge `[dependencies]` from project root `Cargo.toml` into the test library crate |
| `--no-runtime-copy` | NO_RUNTIME_COPY |  | Use a Cargo path dependency for windjammer-runtime (no recursive copy into temp). Also the default when `wj.toml` declares a path dep on `windjammer-runtime` |
| `--copy-runtime` | COPY_RUNTIME |  | Force copying windjammer-runtime into the temp tree (overrides path-dep inference) |
| `--runtime-path` | PATH |  | Explicit path to windjammer-runtime (with `--no-runtime-copy`) |
| `--no-generate-cargo-toml` | NO_GENERATE_CARGO_TOML |  | Skip auto-generated Cargo.toml for library compile |
| `--list` | LIST |  | List discovered test files and functions, then exit without compiling |
| `--allow-empty` | ALLOW_EMPTY |  | Exit 0 when no tests are found (default: finding none is an error) |
| `--interpret` | INTERPRET |  | Run tests (`@test` / `test_*` in `*_test.wj`) in the interpreter: no cargo, no rustc |
| `--simulate` | SIMULATE |  | With --interpret: run each test in the deterministic simulated world (ADR-0021) |
| `--seed` | N |  | With --simulate: the seed of the world |
| `--seeds` | A..B |  | With --simulate: try every seed in A..B (inclusive); a test fails with the first seed that fails it |
| `--faults` | RATE | 0 | With --simulate: probability (0 to 1) that a file or network call fails |
| `--timeout` | SECS |  | With --interpret: stop the run when one test runs longer than SECS seconds, naming the test and its file (exit status 124) |
| `--watch` | WATCH |  | Re-run the tests on every source change |
| `--doc` | DOC |  | Run only the doctests (```wj examples in `///` doc comments) |
| `--compiled` | COMPILED |  | Also build and run each doctest through the Rust backend (default: interpreter only) |
| `--jit-debug` | JIT_DEBUG |  | Interpreted runs: report on stderr which loops run as machine code and why others do not (`wj test`: the counters of the whole run, once) |
| `--for-mut-lower` | FOR_MUT_LOWER | true | Interpreted runs (resolved engine): run a writing loop (`for p in mut v`) whose body uses `p` only through field paths as an index loop over `v`'s element rows (on by default; `WJ_FOR_MUT_LOWER=0` turns it off) |
| `--jit-mutant` | NAME |  | Interpreted runs (debug builds only): leave one machine-code check out (mutation tests) |
| `--jit-inline-step` | JIT_INLINE_STEP |  | Interpreted runs (debug switch): inline a step loop's call statement into the loop's machine code, or call it natively |
| `--jit-shadow-check` | JIT_SHADOW_CHECK |  | Interpreted runs (test switch; always on in debug builds): an exit inside an inlined step call checks the callee's shadow stores against the exit's own values |
| `--gpu` | MODE | off | Interpreted runs (resolved engine): `force` runs every eligible loop through the GPU worker, each result verified against the CPU (the output is the CPU's); `off` (the default) never does |
| `--gpu-spool` | DIR |  | Interpreted runs: the GPU worker's spool directory (default: the user's cache directory) |
| `--gpu-no-default-root` | GPU_NO_DEFAULT_ROOT |  | Interpreted runs (test switch): act as if this user had no default spool root (no home directory, or the known-folder lookup failed), so the "no spool root" route is testable without changing the user's account |

## `wj replay`

Step through a recorded (`wj run --record LOG`) or simulated run deterministically: breakpoints, stepping, going back, and the values of bindings at any step, from a script of commands (ADR-0035)

```text
Usage: wj replay [OPTIONS] <LOG PROGRAM>...
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATHS>` | LOG PROGRAM |  | `LOG PROGRAM`: an effect log written by `wj run --record` and the program it recorded; with --simulate, only `PROGRAM` |
| `--script` | FILE |  | Debugger commands, one per line (`break LINE [if EXPR]`, `continue`, `step [N]`, `next`, `finish`, `back [N]`, `print EXPR`, `watch NAME`, `locals`, `where`); `-` or no script reads them from standard input |
| `--json` | JSON |  | Print the events as JSON Lines, one object per line (for agents and scripts) |
| `--simulate` | SIMULATE |  | Debug the run of the deterministic simulated world instead of a recorded one (as `wj run --simulate`) |
| `--seed` | N | 1 | With --simulate: the seed of the world |
| `--faults` | RATE | 0 | With --simulate: probability (0 to 1) that a file or network call fails |
| `--allow` | EFFECT[=RESOURCE] |  | Grant a capability as the recording did, `EFFECT[=RESOURCE]` (repeatable); nothing is performed either way |
| `--at-effect` | K |  | Start stopped at the statement that answers the K-th event of the journal (K counts from 1; a recorded run only) |

## `wj reduce`

Shrink a failing project to a minimal, anonymized reproduction (delta debugging)

```text
Usage: wj reduce [OPTIONS] --oracle <SPEC> --output <DIR> <PATH>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | Project directory or .wj file to reduce |
| `--oracle` | SPEC |  | Bug oracle: `rustc-error E0308[:regex]`, `panic` (alias `crash`), `miscompile`, or `cmd '<shell>'` (exit 0 = bug present) |
| `-o`, `--output` | DIR |  | Output directory for the minimal project and repro.md |
| `--jobs` | N | 2 | Candidates evaluated in parallel |
| `--seed` | N | 0 | Seed for the deterministic candidate order |
| `--max-steps` | N | 5000 | Maximum number of oracle runs |
| `--time-budget` | SECS | 3600 | Wall-clock budget for the reduction search, in seconds |
| `--candidate-timeout` | SECS | 300 | Timeout for a single oracle run, in seconds |
| `--keep-names` | KEEP_NAMES |  | Accept a partially anonymized result when some names cannot be renamed without losing the bug |
| `--wj-bin` | WJ |  | Compiler binary used by the oracles (default: this executable) |
| `-v`, `--verbose` | VERBOSE |  | Print progress counts to stderr (never source text) |

## `wj fmt`

Format Windjammer code

```text
Usage: wj fmt [OPTIONS] [PATH]...
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--check` | CHECK |  | Check formatting without applying changes (non-zero exit if changes are needed) |
| `--rust` | RUST |  | Format generated Rust crates with `cargo fmt --all` instead of .wj files |
| `<PATHS>` | PATH |  | Files or directories to format (default: current directory); `-` reads stdin |

## `wj fix`

Migrate deprecated surface syntax (`println!`, `vec![]`, `format!`, ...) to Windjammer forms and add the `mut` of changed locals (WJ0051)

```text
Usage: wj fix [OPTIONS] <PATH>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | File or directory to rewrite in place |
| `--check` | CHECK |  | Do not write; exit non-zero if any file would change |
| `--docs` | DOCS |  | Also migrate ```windjammer / ```wj code fences in .md files |

## `wj lint`

Run Rust leakage linter on .wj files (W0001-W0004)

```text
Usage: wj lint [OPTIONS] <PATH>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | File or directory to lint |
| `--strict` | STRICT |  | Fail on warnings (for CI) |

## `wj check`

Type check without building

```text
Usage: wj check [OPTIONS] [PATH]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | Path to .wj file or directory (default: current directory) |
| `--json` | JSON |  | Output diagnostics as machine-readable JSON (docs/diagnostics-schema.json) |
| `--watch` | WATCH |  | Re-check whenever a .wj file changes |
| `--fix` | FIX |  | Apply machine-applicable fixes (W0007/W0008 rewrites, `.as_str()` removal, ...) |
| `--error-format` | FORMAT |  | Diagnostic format: `human` (default) or `agent`, one compact line per diagnostic (location, code, message, first help, fixes) for tools and coding agents; `WJ_ERROR_FORMAT=agent` sets it for every command |
| `--no-ignore` | NO_IGNORE |  | Check every `.wj` file under the path, including generated (`gen/`, `build/`, ...) and git-ignored directories that `wj check` leaves out by default |

## `wj add`

Add a dependency to wj.toml

```text
Usage: wj add [OPTIONS] <PACKAGE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PACKAGE>` | PACKAGE |  | Package name |
| `-f`, `--features` | FEATURES |  | Comma-separated list of features |
| `-p`, `--path` | PATH |  | Local path dependency |
| `--git` | URL |  | Git dependency URL |
| `--rev` | SHA |  | Pin a git dependency to this commit (needs --git; not with --branch) |
| `--branch` | NAME |  | Follow this branch of a git dependency (needs --git; not with --rev) |

## `wj lock`

Resolve dependencies and write or verify wj.lock (exact revisions and content hashes)

```text
Usage: wj lock <COMMAND>
```

## `wj lock update`

Re-resolve every path and git dependency, in dependency order, and write wj.lock

```text
Usage: wj lock update [DIR]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<DIR>` | DIR |  | Project directory (default: the current directory) |

## `wj lock check`

Verify that wj.lock matches the manifests and dependency contents; exit 1 when it does not

```text
Usage: wj lock check [DIR]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<DIR>` | DIR |  | Project directory (default: the current directory) |

## `wj remove`

Remove a dependency from wj.toml

```text
Usage: wj remove <PACKAGE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PACKAGE>` | PACKAGE |  | Package name |

## `wj update`

Update Windjammer to the latest version

```text
Usage: wj update [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--check` | CHECK |  | Check for updates without installing |
| `--force` | FORCE |  | Force reinstall even if already up to date |

## `wj stats`

Show error statistics

```text
Usage: wj stats [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--clear` | CLEAR |  | Clear statistics |
| `-v`, `--verbose` | VERBOSE |  | Show detailed statistics |

## `wj errors`

Browse the diagnostics of a file or project (summary by code, filterable)

```text
Usage: wj errors [OPTIONS] [PATH]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | .wj file or project directory (default: current directory) |
| `--code` | CODE |  | Show only this diagnostic code (e.g. WJ0010, W0002) |
| `--severity` | SEVERITY |  | Show only this severity (error, warning) |

## `wj docs`

Search the offline docs index (stdlib signatures, built-in methods, idioms, verified examples, error codes); with no query, generate error documentation

```text
Usage: wj docs [OPTIONS] [QUERY]...
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<QUERY>` | QUERY |  | Search terms, e.g. `wj docs hashmap entry` (all terms must match) |
| `--limit` | LIMIT | 8 | Maximum number of search results |
| `--json` | JSON |  | Print search results as JSON |
| `-o`, `--output` | OUTPUT | ./docs/errors | Output directory for generated docs |
| `-f`, `--format` | FORMAT | html | Format (html, markdown, json) |

## `wj explain-ownership`

Explain inferred ownership, clones and numeric widths for a file (rule IDs and use sites)

```text
Usage: wj explain-ownership [OPTIONS] <FILE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<FILE>` | FILE |  | Windjammer source file |
| `--fn` | NAME |  | Only this function (`name` or `Type::name`) |
| `--json` | JSON |  | Machine-readable JSON output |

## `wj explain-effects`

Explain the effects (files, network, environment, processes, time, randomness, FFI) each function performs

```text
Usage: wj explain-effects [OPTIONS] <PATH>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH |  | Windjammer source file or project directory |
| `--fn` | NAME |  | Only this function (`name` or `Type::name`) |
| `--json` | JSON |  | Machine-readable JSON output |

## `wj economics`

Report the economic dimensions of a file (docs/economics/DEFINITION.md); today the source dimension

```text
Usage: wj economics [OPTIONS] <FILE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<FILE>` | FILE |  | Windjammer source file |
| `--dims` | DIMS | static | Dimensions to report (comma-separated); `static` (source: lines, characters, tokens, ceremony) |
| `--twin` | FILE.rs |  | A hand-written Rust twin of the program: also report its counts and the Windjammer / Rust ratios |
| `--json` | JSON |  | Machine-readable JSON output |

## `wj optimize`

Show what the post-codegen optimizer changes in a file's emitted Rust, with each pass's soundness argument

```text
Usage: wj optimize [OPTIONS] [FILE]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<FILE>` | FILE |  | Windjammer source file |
| `--explain` | EXPLAIN |  | Report each pass that changed the file: edit count, soundness section, default state |
| `--pass` | NAME |  | Only this pass (an unknown name is an error that lists the known passes) |
| `--list` | LIST |  | List every optimizer pass: name, default state, rewrite and soundness section |
| `--json` | JSON |  | Machine-readable JSON output |

## `wj caps`

What the project's dependencies are known to do (per-package capabilities and the lock file)

```text
Usage: wj caps [OPTIONS] <ACTION> [PATH]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<ACTION>` | ACTION |  | `show` the effects each dependency performs and whether .wj-capabilities.lock covers them; `approve` records them in the lock file (review with `show` first) |
| `<PATH>` | PATH |  | Project directory (default: the current directory) |
| `--json` | JSON |  | Machine-readable JSON output (show) |

## `wj rust-surface`

Generate the signature surface of a Rust crate dependency (ADR-0026) from its source

```text
Usage: wj rust-surface [OPTIONS] <CRATE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<CRATE_NAME>` | CRATE |  | Crate name as in wj.toml `[dependencies]` |
| `--fn` | NAME |  | Only these functions (repeatable); the cache copy always has every function |
| `--all-pub` | ALL_PUB |  | Every public free function that maps (the default) |
| `--write` | WRITE |  | Write an editable copy to rust/<crate>.wji (source: commit it, it wins over the generated one) |
| `--path` | DIR |  | Project directory (default: the current directory) |

## `wj explain`

Explain an error code

```text
Usage: wj explain <CODE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<CODE>` | CODE |  | Error code to explain (e.g., WJ0001, E0425) |

## `wj agent-index`

Generate agent index artifacts for MCP (errors, stdlib, spec JSON)

```text
Usage: wj agent-index [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `-o`, `--output` | OUTPUT | agent_index | Output directory |

## `wj shader-compile`

Compile .wjsl shader to WGSL (with type checking)

```text
Usage: wj shader-compile [OPTIONS] <FILE>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<INPUT>` | FILE |  | Path to .wjsl file |
| `-o`, `--output` | FILE |  | Output path for .wgsl file (default: stdout) |

## `wj validate-wjsl`

Validate WJSL shader files (transpile to WGSL and check for errors)

```text
Usage: wj validate-wjsl <DIR>
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | DIR |  | Path to directory containing .wjsl files |

## `wj eject`

Eject to a standalone Cargo project (the `wj build` output plus vendored path dependencies)

```text
Usage: wj eject [OPTIONS] --output <OUTPUT> [PATH]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `<PATH>` | PATH | . | Windjammer file or project directory |
| `-o`, `--output` | OUTPUT |  | Output directory (must be absent or empty) |
| `-t`, `--target` | TARGET | rust | Target platform (rust, wasm) |
| `--library` | LIBRARY |  | Library crate (as `wj build --library`) |
| `--module-file` | MODULE_FILE |  | Generate mod.rs re-exports (as `wj build --module-file`) |

## `wj clean`

Clean build artifacts and stale temp files

```text
Usage: wj clean [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--all` | ALL |  | Also clean local target/ directories (deep clean) |
| `--sidecars` | SIDECARS |  | Only remove legacy `*.wj.meta` sidecars next to sources under the current directory |
| `--tmp` | TMP |  | Remove stale `wj-*` scratch directories from the OS temp dir (dry run unless --yes) |
| `--generated` | GENERATED |  | Remove the project's generated `gen/` and `build/` directories, never one that holds tracked files (dry run unless --yes) |
| `--older-than-hours` | OLDER_THAN_HOURS | 6 | With --tmp: only directories older than this many hours |
| `--yes` | YES |  | With --tmp or --generated: actually delete (default is a dry run) |
| `--wait` | WAIT |  | With --all: wait for a running build to release the shared cache instead of refusing |

## `wj cache`

Manage the shared Cargo target cache (outside application repos)

```text
Usage: wj cache <COMMAND>
```

## `wj cache path`

Print the shared (or --verify) Cargo target directory

```text
Usage: wj cache path [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--verify` | VERIFY |  | Use the ephemeral verify cache (integration / codegen cargo checks) |

## `wj cache status`

Show cache sizes and free disk

```text
Usage: wj cache status
```

## `wj cache prune`

Reclaim space (old incremental; aggressive when disk is low)

```text
Usage: wj cache prune [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--aggressive` | AGGRESSIVE |  | Also clear debug incremental trees when reclaiming |
| `--force` | FORCE |  | Also delete what a running build holds or wrote within the last hour (normally left alone) |
| `--wait` | WAIT |  | With --force: wait for a running build to finish instead of refusing |

## `wj cache warm`

Pre-build the runtime for programs that use no network/async code (first compiled build becomes warm)

```text
Usage: wj cache warm
```

## `wj cache setup`

Write env.sh / env.ps1 for bare `cargo` invocations

```text
Usage: wj cache setup
```

## `wj version`

Show this wj's identity: version, commit, commit date, dirty flag, build profile, build date

```text
Usage: wj version [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--json` | JSON |  | Machine-readable output |

## `wj doctor`

Find every wj on PATH, flag stale or conflicting builds and a missing shared cache, and print the fixes (exit 1 on problems)

```text
Usage: wj doctor [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--json` | JSON |  | Machine-readable output |
| `--expect-head` | EXPECT_HEAD |  | Only check that the wj PATH resolves first was built from HEAD of the enclosing compiler checkout (merge gate) |
| `--strict` | STRICT |  | Also fail (exit 1) on warnings, such as a wj built from an older commit than the enclosing checkout |
| `--pin` | PIN |  | Print the toolchain pin line for this wj (its source key), ready to paste under `[toolchain]` in wj.toml |

## `wj install-dev`

Atomically install this wj (or --from another build) to ~/.cargo/bin/wj, keeping a timestamped backup

```text
Usage: wj install-dev [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--to` | PATH |  | Destination (default: $CARGO_HOME/bin/wj, else ~/.cargo/bin/wj) |
| `--from` | PATH |  | Binary to install (default: the running wj) |
| `--force` | FORCE |  | Install even if it is older than what is installed |
| `--dry-run` | DRY_RUN |  | Print what would happen without writing anything |

## `wj self-install`

Install wj and plugins to ~/.wj/bin/ and ensure PATH

```text
Usage: wj self-install [OPTIONS]
```

| Argument | Value | Default | Description |
|---|---|---|---|
| `--dry-run` | DRY_RUN |  | Print what would be installed (binary, plugins, embedded std/ files) without writing anything |
