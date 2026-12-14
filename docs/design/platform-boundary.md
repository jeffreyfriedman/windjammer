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
- (b) cfg on a statement or expression inside a shared function body: counted by the gate, the baseline only goes down.
- (c) `cfg!(...)` runtime branch: counted by the gate; both arms compile everywhere, but the choice is still OS knowledge in shared code.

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

`tests/platform_cfg_gate_test.rs` (in the `all` test binary) walks every non-test Rust file under `src` and `crates` with `syn` and classifies real AST nodes, so multi-line `any(...)`, same-line attributes, `unsafe` blocks, `use` inside a function and calls that merely start with `pub` are all seen. It counts class (b) (an OS cfg on a statement, expression, field, variant, parameter or arm inside shared code, or on an item nested in a function body) and class (c) (`cfg!` and `#[cfg]` inside macro bodies). OS predicates are `unix`, `windows`, `target_os`, `target_family`, `target_vendor` and `target_env`, alone or inside `any`, `all` and `not`.

Exclusions are exact: an item carrying `#[cfg(test)]` or `#[test]` is hidden, and so is a file declared by a test-only `mod x;` (with `#[path]`, and the files it declares in turn). Only `tests/`, `benches/`, `examples/` and `target/` are excluded by path. Platform modules are exempt only from an explicit list (`src/platform.rs`, the LSP `platform.rs`, `crates/windjammer-runtime/src/platform/`, `platform_core/` and `caps_core/fdio.rs`), so a new `platform.rs` elsewhere is checked.

`scripts/ci/platform-cfg-baseline.txt` lists one line per site (`kind|file|enclosing fn|node|predicate`, no line numbers). The test fails on a new site, on a baseline line that is no longer a site (the baseline stays tight), and when the baseline has more lines than the merge base's copy, so a change cannot plant a site and bump the baseline in the same commit, or swap one site for another. The merge base is the fork point from `next/v0.50.0` or `main` (any remote, or `WJ_PLATFORM_CFG_BASE`); when it cannot be computed (a shallow CI clone) the test prints `NOT CHECKED against the merge base` and `WJ_REQUIRE_MERGE_BASE=1` turns that into a failure. A missing baseline file fails the test. Raising the baseline is never the fix; after removing a site run `scripts/update-platform-cfg-baseline.sh`.

The test file also holds the must-fail fixtures: ten planted sources the classifier has to catch, the plant-plus-bump and plant-plus-swap cases against the merge base, and negative controls (whole-item cfgs, test code, non-OS cfgs).

## Left for follow-up

Tracker items: t-ed09fa (grant.rs sites), t-14bcfb (gpu-worker home, `Conn::Up`, the (c) constants), t-f8833e (Windows `symbol()`), t-05b9e5 (cache-dir logic shared by the LSP and gpu-worker), t-d1ceb7 (the gate is Rust because wj has no Rust parser yet). The remaining sites are exactly the lines of the baseline file.
