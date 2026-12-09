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

`scripts/ci/platform-cfg-gate.wj` (interpreted Windjammer). It scans `git ls-files src crates` (tests, benches, examples excluded; text after the first column-0 `#[cfg(test)]` excluded), skips platform modules (`platform.rs`, `platform/`, the unix-only `caps_core/fdio.rs`), counts classes (b) and (c), and compares with `scripts/ci/platform-cfg-baseline.txt`. It exits 1 when either count is above the baseline and `--update` lowers the baseline when counts fall. Raising the baseline is never the fix.

Run from the repository root:

    wj run --allow process --allow "fs.read=$PWD/**" --allow "fs.write=$PWD/**" scripts/ci/platform-cfg-gate.wj

Classification is line-based: an OS cfg attribute whose next non-attribute, non-comment line starts with `fn`, `pub`, `mod`, `use`, `extern`, `impl`, `const`, `static`, `struct`, `enum`, `trait`, `type`, `unsafe` or `async` is class (a); anything else is (b).

## Left for follow-up

See the PR description for the list of remaining (b) and (c) cases with file:line.
