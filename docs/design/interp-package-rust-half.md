---
status: current
last_verified: c3c671d73d16
---
# The interpreter calls a package's own Rust code through the crate host

- **Status:** implemented (the `wt-interp-host` branch)
- **Builds on:** [ADR-0031](../adr/0031-interpreter-crate-host.md), option A (one cached host process per crate set). The
  ADR-0023 in-process bridge is unchanged.

## Problem

Many packages are hybrids: a `wj.toml` with `.wj` sources, plus a Cargo crate whose `lib.rs` mounts both the generated
code and hand-written Rust. The `.wj` sources reach the Rust half in two ways.

1. **`extern fn` declarations** whose bodies are `#[no_mangle] pub extern "C" fn` in `ffi/` or `src/ffi/`
   (a database package: `extern fn pkgrs_from_bits_ffi(bits: u64) -> f64`, with `string` crossing as `FfiString` and
   `Vec<T>` by value).
2. **`crate::<module>::<fn>` paths** into a Rust module that the Cargo `lib.rs` declares (`pub mod frame_trace_ffi;`
   in windjammer-ui).

The compiled build links both. Before this change, the interpreter could only reach scalar externs in the process's
C library, or externs in a `cdylib` that `wj run` alone built (ADR-0023). Under `wj test --interpret`, case 1 failed
with "not implemented by the interpreter" and case 2 failed with E0432. ADR-0031 already serves Rust crates that are
dependencies, but a package's own Rust half is not a dependency, so the ADR did not cover it.

## Decision

The crate host serves the Rust half too. This is ADR-0031 option A with one more input; it needs no new mechanism.

- **What is served.** The root package and every Windjammer path dependency (`package::graph`) contribute their Rust
  half when they have a `Cargo.toml`.
  - Rust modules: the `mod X;` items of the Cargo library root (`[lib] path`, else `src/lib.rs`) that resolve to
    `X.rs` or `X/mod.rs` and that the package's `.wj` files name as `crate::X`. A Windjammer module named `X` wins.
  - Externs: the package's `extern fn` declarations, when it has an `ffi/` or `src/ffi/` directory. This is the same
    rule that `wj test --compiled` uses to mount `ffi`.
  - Only hand-written files are mounted. A `mod.rs` that begins with the header the compiled build writes
    (`module_system::GENERATED_MOD_RS_HEADER`) is build output and can declare modules that exist only as `.wj`
    sources, so it is left out, for a Rust module and for `ffi` alike, and one warning names the file. A call to an
    extern that lost its body this way fails with `[ffi.extern_fn]`, the id the warning carries.
  - A package with nothing left to serve needs no host, so `--interpret` runs neither cargo nor rustc for it. Cargo
    runs only when a program names a surfaced crate or a hand-written Rust module, or a package has a mounted `ffi`.
- **How.** The host gets one generated library crate per such package, `pkgs/<crate>/` with crate name
  `wj_pkg_<crate>`.
  - It mounts the referenced modules and `ffi` with `#[path]`, so it compiles only the hand-written files. The
    package's own `lib.rs` (which `include!`s generated code) is never needed.
  - It declares the externs exactly as the compiled build does (`function_extern_generation.rs`: `string` is
    `FfiString`). It wraps each one in an owned Rust function that converts with `string_to_ffi` and
    `ffi_to_string`, as the compiled call sites do.
  - Its dependencies are the package's Cargo `[dependencies]`, with paths made absolute and `windjammer-runtime`
    pointed at this compiler's runtime. Path dependencies that are Windjammer packages are left out: their Rust is
    generated code, which the host cannot build without compiling the package.
- **Signatures.**
  - Module functions come from the same generator as crate surfaces (`rust_surface_gen` over `X.rs`), keyed
    `<crate>::X::f`. A `use crate::X::f` in that package binds to that key.
  - Externs are keyed `<crate>::extern::<name>` and found by name from the `extern fn` call, which is where the
    interpreter dispatches externs today. The C library and the ADR-0023 bridge keep their place as fallbacks.
  - `CrateFnSig::call` carries the Rust callee path, and `CrateFnSig::ffi` carries the grant resource.
- **Capabilities.**
  - Externs are gated `ffi(<fn name>)`, the resource `cap_gate_ffi` already used for externs.
  - Module functions are gated `ffi(<crate>)`, as ADR-0031 gates crate functions.
  - So an existing `[capabilities]` table keeps the meaning it had. The ADR-0031 consequence still holds: no table
    means no `ffi` under the local profile. The call is refused before it runs; it never returns a different result.
- **Cache key.** It hashes the generated package crates and the contents of every mounted `.rs` file, so editing
  `ffi/*.rs` rebuilds the host once.

## Limits (reported, not silent)

- A Rust module that uses `crate::` items of the real crate (generated code), or an `ffi` file that uses another
  Windjammer package's generated Rust, does not build in the host. The host build error names the file, and the
  compiled loop still runs it.
- Opaque handle types declared inside a package module are not served yet. The call is a preflight report naming the
  function.

## Equivalence

Every case has a parity test in `tests/interpreter_package_rust_test.rs`: the same project runs under
`wj test --interpret` and `wj test --compiled`, and both must report the same passing tests. Each case also has a
must-fail mutation, a wrong expected value, which both loops must report as failing.
