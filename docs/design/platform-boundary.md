---
status: current
last_verified: 1ac25d85eec8
---
# Platform boundary

Shared code compiles the same way on every OS. OS differences live behind one small platform interface per crate.

## Why

`symbol()` in `src/interpreter/c_library.rs` had `#[cfg(target_os = "linux")] libs.extend(...)` in the middle of a shared function. A clippy autofix on macOS saw an unmutated `libs`, removed `mut`, and the Linux build broke. A cfg statement inside a shared body means each OS compiles a different function, and no single-OS tool (clippy, rustfmt, an autofix, a reviewer) can see all of them.

## The rule

1. Shared code calls `platform::name(...)` (`src/platform.rs` in the compiler crate, `src/platform.rs` in each other crate that needs one).
2. Each OS provides a whole item (fn, mod or impl) with an identical signature. The `#[cfg]` goes on the item, never on a statement or expression inside a function body, and there is no `cfg!(...)` runtime branch on `target_os`, `windows` or `unix` in shared code.
3. Signatures are written in portable terms (paths, bytes, `Option`, `Vec`), not OS types. A function an OS has nothing to do for still exists there, returning the neutral value (`None`, `Vec::new()`, `Ok(())`).
4. Choose by the build target (`target_os`, `target_env`), never by a runtime probe or a guess.
5. Whole-item cfgs elsewhere (class a below) are allowed: a `#[cfg(unix)] fn f` paired with a `#[cfg(not(unix))] fn f` is the same interface with the platform module inlined. New code prefers the platform module.

## Classes

- (a) whole item that is part of a platform interface: allowed.
- (b) cfg on a statement or expression inside a shared function body (also a match arm, field, variant, parameter, an item declared inside a fn body, and a `#[cfg]` or `#[cfg_attr]` written inside a macro body): counted by the gate, the baseline only goes down.
- (c) `cfg!(...)` runtime branch, wherever it appears: counted by the gate; both arms compile everywhere, but the choice is still OS knowledge in shared code.
- (u) a cfg key or cfg attribute name the gate's registry does not class: never baselined, it fails the gate until the key is classed.

## Moving a (b) case

1. Name what the OS-specific piece does, as a function of portable inputs (`make_executable(&Path) -> io::Result<()>`).
2. Add one fn per OS to the platform module, same signature; the fallback arm is `cfg(not(any(...)))`.
3. Replace the cfg'd statement with the call. Bindings that only some OS mutated (the `symbol()` bug) disappear, because the function body is now the same everywhere.
4. For a (c) case, make the choice a platform constant or function (`EXE_SUFFIX`, `dylib_name(stem)`).

## Decision: C library lookup (`platform::extra_c_libraries`)

`symbol()` searches the process image first, then `platform::extra_c_libraries() -> Vec<Library>`. On glibc Linux (`target_os = "linux", target_env = "gnu"`) that is `libm.so.6`, because glibc keeps libm separate. On musl, macOS and the BSDs the vector is empty, because libm is part of libc / the system library the process already exports. The split is by `target_env` at build time, so there is no hard-coded fallback name and no runtime guessing. Windows has no implementation yet (see follow-up).

### Follow-up: Windows `symbol()` is `None`

`symbol()` is `#[cfg(unix)]`, so on Windows interpreted `extern fn` cannot call C at all. Proposed design: make `symbol()` portable over a `platform::` pair `load_process_symbol(name) -> Option<*const ()>` and `extra_c_libraries()`, using `libloading::os::windows::Library` (`Library::this()` = GetModuleHandle(NULL) plus `Library::open_already_loaded` for `ucrtbase.dll`, then `msvcrt.dll`; symbols by GetProcAddress). The compiled path links the same names against the UCRT. It needs a Windows build to verify, so it is not part of this change.

## Gate

`tests/platform_cfg_gate_test.rs` (in the `all` test binary) walks every non-test Rust file under `src`, `crates` and the root `build.rs` with `syn` and classifies real AST nodes, so multi-line `any(...)`, same-line attributes, `unsafe` blocks, `use` inside a function and calls that merely start with `pub` are all seen. A build script is scanned because it runs on the host, so an OS cfg there tests the wrong machine when cross-compiling.

A predicate names a platform when a leaf of its `any`/`all`/`not` tree is `unix`, `windows`, `target_os`, `target_family`, `target_vendor`, `target_env`, or `target_arch` with a `wasm*` value (the web target is a platform like any OS; `target_arch = "x86_64"` is hardware and is not counted). Both attribute spellings are read: `cfg`, and `cfg_attr` (its first argument, and any `cfg(..)` nested in its attribute list, is the predicate; `#[cfg_attr(windows, allow(unused_mut))] let mut` is the per-OS lint shape that started this work). The same item-versus-statement rule applies to both.

Exclusions are exact: an item carrying `#[cfg(test)]` or `#[test]` is hidden, and so is a file declared by a test-only `mod x;` (with `#[path]`, and the files it declares in turn). Only `tests/`, `benches/`, `examples/` and `target/` are excluded by path. Platform modules are exempt only from an explicit list of four (`src/platform.rs`, the LSP `platform.rs`, `crates/windjammer-runtime/src/platform/` and `platform_core/`), so a new `platform.rs` elsewhere is checked, and so is `caps_core/fdio.rs` (a unix-only module, not a platform module; its sites are baselined and tracked).

### The registry

Every cfg key is classed in `KEYS` (Platform, WasmArch or Other) and every cfg attribute name in `CFG_ATTRS` (`cfg`, `cfg_attr`). A key or `cfg*` attribute the registry does not know is a class (u) site and fails the gate until someone classes it, so the next missed key is a test failure, not a review round. `registry_every_cfg_attribute_name_and_key_is_classed` walks every attribute name against every key (bare, `not`, `any`, `all`, and `cfg!`) and demands red for each platform key and green for each other one; `registry_is_red_when_any_classification_is_removed` removes each row in turn and shows the walk go red.

### The invariant, where it is enforced, and the must-fail that proves it

- Invariant: the baseline (`scripts/ci/platform-cfg-baseline.txt`, one line per site) may only shrink. A change cannot add a site and add its baseline line in the same commit, and cannot swap one site for another.
- Enforced in two places. (1) Every run of `platform_cfg_gate_test`: no new site, no stale line, and a missing baseline file fails closed. (2) The merge-base comparison `the_baseline_is_not_longer_than_the_merge_bases`, which needs git history. Lane checkouts are shallow (`fetch-depth: 2`), so that comparison runs in its own step, `linux:platform-cfg-merge-base` in `scripts/ci/jobs/platform-cfg.steps` (script `scripts/ci/platform-cfg-merge-base.sh`). `ci.sh submit` puts `#platform-cfg` on the first Linux suite shard of every suite job whose tree carries the steps file, so every per-PR suite run checks it; `tests:#platform-cfg` runs it alone. The base is never a branch of the lane's repo, which can be a stale snapshot: `ci.sh submit` records the PR's real merge base with next/v0.50.0 (the nearest across every ref that tracks it, refreshed first) in the job-spec commit as the trailer `Platform-cfg-base`, and checks after the scrub that the lane's copy is that commit's scrubbed image. The step unshallows, requires that base to be an ancestor, and sets `WJ_REQUIRE_MERGE_BASE=1`, so an unreachable base is a failure, never a note. In any other run without history the test prints `NOT CHECKED` and passes; that run is not the enforcement point.
- Introducing the gate: a merge base without the baseline file passes under `WJ_REQUIRE_MERGE_BASE` only when this change adds the file AND the opt-in `WJ_PLATFORM_CFG_ALLOW_INTRODUCE=1` is set. `ci.sh submit` records the opt-in (trailer `Platform-cfg-allow-introduce: yes`) only while no ref of the base branch carries the file; once the gate has landed it is `no`, and a stale base that predates the file is red.
- Fail closed: only "the baseline path is absent at the merge base" (`git ls-tree` succeeds and lists nothing) means this change introduces the gate. Any git error while reading the merge base's tree is a failure, with or without `WJ_REQUIRE_MERGE_BASE`.
- Must-fail: `must_fail_plant_plus_bump_is_red_through_real_git_with_the_base_required` (a scratch git repository, the same verdict function, the base required) and the same plant-plus-bump commit run through the real tree and the script; the PR shows both red.

`scripts/ci/platform-cfg-baseline.txt` lists one line per site (`kind|file|enclosing fn|node|predicate`, no line numbers). A repeated key reports each site's own line. Raising the baseline is never the fix; after removing a site run `scripts/update-platform-cfg-baseline.sh`.

The test file also holds the must-fail fixtures (planted sources the classifier has to catch: statements, `cfg_attr`, `target_arch = "wasm32"`, the root `build.rs`, `fdio.rs`, a new `platform.rs`), the plant-plus-bump and plant-plus-swap cases against the merge base, and negative controls (whole-item cfgs, test code, non-platform cfgs).

## Left for follow-up

Tracker items: t-ed09fa (grant.rs sites), t-14bcfb (gpu-worker home, `Conn::Up`, the (c) constants), t-f8833e (Windows `symbol()`), t-05b9e5 (cache-dir logic shared by the LSP and gpu-worker), t-d1ceb7 (the gate is Rust because wj has no Rust parser yet). The remaining sites are exactly the lines of the baseline file.

## Decision: grant file operations (`caps_core/grant/platform.rs`)

`Grant::open_write`, `entry_op`, `rename_op`, `dir_all_op` and `path_of_open_file` had a `#[cfg(unix)]` body and a
`#[cfg(not(unix))]` body inside one function (ten class (b) sites in `crates/windjammer-runtime/src/caps_core/grant.rs`;
the task text named `src/interpreter/builtins/grant.rs`, which has since moved there). Each is now one portable method
that calls `platform::<name>(self, ...)`; `grant/platform.rs` defines the function once per OS with one signature (and
the unix-only `checked_parent` helper, a whole-item cfg). Unix decides on descriptors through `fdio`; other platforms
check by name and return `Ok(None)` (the caller does the operation by name), as before. No behavior change.
The two `cfg!(target_arch = "wasm32")` sites in `Grant::check` (class c) are not part of this step.
`scripts/ci/platform-cfg-baseline.txt` still lists the ten class (b) lines: it is lowered only by
`scripts/update-platform-cfg-baseline.sh` (a `cargo test` run, not run on the PC), so that step is left to the Mac.
