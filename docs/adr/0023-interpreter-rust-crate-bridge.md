---
status: proposed
last_verified: 64f766f27508
---
# ADR-0023: Interpreter host bridge for Rust code and Rust-crate dependencies

- **Status:** Proposed (spike landed)
- **Date:** 2026-10-11
- **Related:** [ADR-0012](0012-rust-interop-boundary.md), [ADR-0022](0022-interpret-by-default.md), `src/interpreter/host_bridge.rs`, `src/cli/host_build.rs`, `src/package/graph.rs`

## Context
Windjammer reaches Rust through `extern fn` declarations (ADR-0012 option A). The compiled path emits them as
`extern "C" { fn f(a: i64, s: FfiString) -> FfiString; }` and links the project's hand-written Rust (`ffi.rs`
next to `wj.toml` or in `src/`) plus the `wj.toml` Rust dependencies through Cargo. The interpreter cannot compile
Rust, so before this ADR every `extern fn` call was "unsupported", and any project touching a Rust crate could only
run compiled. For `wj run` to be the default dev loop (ADR-0022), those projects must run interpreted too.

## Decision (spike implemented)
Compile the project's Rust **once** into a cached dynamic library and call it from the interpreter through
generated C-ABI shims:

1. `cli::host_build::ensure` creates a `cdylib` crate in the wj cache: `#[path]` modules for every hand-written
   `.rs` file (the files the compiled build links), the Rust dependencies rendered by the same `Cargo.toml` line
   generator the compiled build uses, and `wj_host_shims.rs` from `interpreter::host_bridge::shim_source`.
2. Each `extern fn f` gets `__wj_shim_f(args: *const WjVal, n: usize, out: *mut WjVal) -> i32`, a uniform
   signature that unpacks [`WjVal`] (int / float / bool / UTF-8 string) and calls the real `extern "C" fn f`
   symbol with the **same C signature the compiled path uses** (`FfiString` for strings). One ABI, one Rust
   implementation, two callers.
3. The crate is keyed by a hash of: wj version, shim source (all signatures), dependency lines, every Rust source
   path and content. Hit: one `stat`, the library is `dlopen`ed (libloading). Miss: one `cargo build --release`.
4. Types that cannot cross the bridge are rejected before anything runs, naming the item:
   ``extern fn `f`: parameter `v: Vec<int>` cannot cross the host bridge (supported: integers, floats, bool, string)``.
   `wj run` then falls back to the compiled path (ADR-0022); `wj run --interpret` exits 2 with that message.
5. Calls into a Rust-crate dependency that are *not* wrapped by an `extern fn` (`serde_json::to_string(x)`) are
   reported by the preflight (`deps.rust_crate`) and run compiled.

## Measured (spike, this machine, loaded)
See `docs/INTERPRETER.md` "Rust code via the host bridge": first run (cargo build of the bridge) vs cached run.

## Not covered yet (next experiments, in order)
1. Structs and `Vec`/`Option` across the bridge: generate `#[repr(C)]` mirrors or a length-prefixed encoding in the
   shim; first experiment: `Vec<i64>` and `Option<string>` via (ptr, len) and a tag.
2. Opaque handles (`extern struct`): pass `u64` handles minted by the shim; a table in the library owns the objects.
3. Callbacks from Rust into interpreted closures: a C trampoline with a context pointer back into the interpreter.
4. Generic Rust APIs: out of scope; wrap them in a concrete `extern fn`.

## Kill criteria
- Cached-run overhead above 10 ms for a project with a bridge, or first-run build above the compiled `wj run` time
  for the same project: the bridge must never make the dev loop slower than compiling.
- Any divergence between bridged and compiled results on the gated fixtures (`tests/interpreter_projects_test.rs`
  `host_bridge_*`): the bridge is removed rather than special-cased.
- Platform without `dlopen` (wasm hosts): the bridge is disabled there and the fallback applies.

## Amendment 1: pointers, slices, out-parameters and `Vec` (design; nothing below is implemented)

### Why
A survey of one game project's 502 `extern fn` declarations found 11 pointer-shaped types the bridge rejects by name
(`*mut f32` 21 declarations, `*const f32` 20, `*mut u8` 10, `*const u32` 7, `*const u8` 6, `&f32` 3, `*mut i32` 3, `*mut u64` 2,
`Vec<f32>` 2, `*const GpuVertex` 1, `&str` 1). Every other type is an integer, float, bool or string and already crosses.
`&str` is already carried (`abi_of` maps `&string`-like references to `Abi::Str`); it only needs a test (step 0 below).
Call sites take four shapes: `f(&mut x)` for a local scalar (out-parameter), `f(arr.as_mut_ptr(), n)` /
`f(arr.as_ptr(), n)` for an array buffer, `let (ptr, len) = string_to_ffi(s)` (a user helper returning a
`(*const u8, usize)` pair), and a returned `*const f32` into memory the Rust side owns.

### Decision
**The interpreter never holds a machine address of its own memory.** A pointer into interpreted data is a *borrow token*
(which array or place, which offset, element type), resolved when a call happens. Only the bridge call turns a token
into an address, and only for the length of that call.

1. **Who copies: the host, once per call; the shim never copies.** For each distinct array named by a pointer argument
   the host allocates one typed, aligned scratch buffer, copies the elements in, passes its address in a `WjVal`
   (tag 5), and frees it when the call returns. The shim only casts `a[i].ptr` to `*const T` / `*mut T`, so the library
   keeps one uniform signature per extern. (The one exception, `Vec<f32>` by value, is item 6.)
2. **Retention is forbidden by declaration.** The scratch buffer is freed when the call returns, so Rust that keeps the
   pointer (a stored `*const u8`, a callback registered with it, a GPU resource built over it) reads freed memory on its
   next call. The compiled path has the same hazard only when the caller's array moves, so a retaining extern is a
   *divergence*, not parity. It is excluded by declaration, never by name or by detection: an extern whose pointer
   parameter outlives the call must be declared `@retains(ptr)` (the decorator names the parameter that is kept), and
   the interpreter refuses to bridge it with a diagnostic naming the function and saying the pointer would dangle. An
   undeclared retaining extern remains the Rust author's bug and is documented as undefined behavior, as in the
   compiled path; the declaration is the only way the bridge can be told.
3. **Aliased pointers share one buffer.** Two pointer arguments into the same array (`f(a.as_ptr(), a.as_mut_ptr())`
   or the same pointer twice) resolve to one scratch buffer, so a write through one is seen through the other, as in the
   compiled path. The bridge keys buffers by array identity and gives each token its offset into that one buffer.
   Separate buffers per argument, with last-write-wins on copy-back, is rejected: it would show a result the compiled path
   cannot produce. Copy-back happens once per buffer, after the call.
4. **Write-back and mutability.** After the call each buffer whose array was reached through a `*mut T` or `&mut T`
   parameter is copied back into the array range or place the token names. `&mut x` of a local scalar is a one-element
   buffer written back into `x`. `*const T` and `&T` are copied in and never written back: **`&T` is not writable.** A
   callee that writes through `&T` is a declaration bug; the three game declarations that take `&f32` and write through
   it (the survey's `&f32` 3) must be changed to `&mut f32` / `*mut f32` in the game repository. That is filed for the
   game repo, not worked around here.
5. **Length is declared, not inferred.** A pointer and its length are paired by declaration, never by position. The
   `extern` declaration names the pairing, `@len(ptr = n)` (parameter names, so reordering a signature cannot
   break it). A pointer with no declared length passes the whole array from the token's offset and gets no length check. A
   declared `n` larger than the elements available from the offset is a runtime error naming the extern, the pointer and
   both numbers (the compiled path would read out of bounds); a smaller `n` passes the full buffer and the callee reads
   fewer. The check is on the interpreter only.
6. **Returned pointers are handles, not addresses.** A `*const T` returned by an extern
   (`animation_player_get_bone_matrices`) becomes an opaque `ForeignPtr` value: a distinct type the program cannot build
   from a `usize` or an integer literal, cannot do arithmetic on, and cannot read through. It can be stored, compared to
   `null`, and passed back into an extern. The bridge keeps a table mapping each issued handle to the real address and
   its extern; on the way back in, a handle that is not in the table (forged by transmute-like tricks, stale after the
   table is cleared, or from another extern's result) is an interpreter error, never passed to Rust. The table entry is
   dropped when the program drops the value or the run ends. The interpreter does not borrow the Rust memory (Rust may
   free or move it at its next call). A copy-out (`ffi::read_f32(ptr, n)`, copy at the moment of the call) is the follow-up
   when a program needs the contents; the bone-matrix copy-out can wait until one does. A borrowed live view is never
   offered.
7. **`Vec<f32>` by value** is copied in as `(ptr, len)` and the shim builds a fresh owned `Vec<f32>` from the buffer and
   passes it (as the shim already does for `FfiString`). This is the one place the shim copies, and it is the same copy
   the compiled path makes by moving a `Vec`: the callee owns its argument, so nothing of the interpreter's memory is
   shared and item 1's "the shim never copies" covers only pointer arguments.
8. **Structs behind a pointer** (`*const GpuVertex`) are not in this step: they need a generated `#[repr(C)]` mirror with
   C alignment. They stay rejected by name until a program that needs them is in front of us.
9. **Element types** are the scalars the bridge carries (`u8 u16 u32 u64 i8 i16 i32 i64 f32 f64 usize isize bool`), and
   `*mut u8` / `*const u8` also accept a string's bytes (the `string_to_ffi` shape).
10. **Capability.** Every bridged call, pointer-carrying or not, is gated on the ADR-0021 `ffi` capability
    (`cap_gate_ffi`, resource = the function name). Under `--sandbox` the call is denied; outside it the program needs an
    explicit `ffi = ["<name>"]` grant. Nothing in this amendment loosens that gate: a pointer argument is no different
    from a scalar one for authority, and the new surface (`as_ptr`, `ForeignPtr`) adds no way to reach Rust without
    going through a gated extern.

### Interpreter surface this needs
Two new decorator kinds, `@retains(ptr)` and `@len(ptr = n)`, registered with the other decorators; arguments are
top-level `key = value` pairs or bare parameter names, never a nested call. Both are valid only on an `extern fn`, and an
unknown parameter name is a checker error.
`&mut x` of a place as an argument (exists for ordinary calls), `Array::as_ptr()` / `as_mut_ptr()` and `String::as_ptr()`
returning a borrow token (known to the checker but not run by the interpreter; `String.as_ptr` is the WJ0015 gap), tuples
of `(*const u8, usize)` as ordinary values, the `ForeignPtr` type, and raw-pointer types (`*const T`, `*mut T`) accepted
in `abi_of`. `WjVal` gains tag 5, a buffer: `ptr`/`len` are the host scratch buffer and element count, `i` carries the
element kind and a mutable bit.

### Order of work
(0) A `&str` test on the existing string path. (1) `&mut x` scalar out-parameters (the 29 declarations with
`*mut f32` / `*mut i32` / `*mut u64`, plus the `&f32` ones once the game declares them `&mut`, cover most of physics and
particles). (2) Array buffers with `as_ptr` / `as_mut_ptr`, declared lengths, shared buffers for aliases, and the `ffi`
gate test. (3) Foreign handles returned from externs. (4) `Vec<f32>`. (5) Structs only on demand.

### Tests
Each step gets a bridged fixture (`tests/interpreter_projects_test.rs` `host_bridge_*`) with a small Rust file next to
the program, run `--interpret` and `--compiled` with identical output: a `&str` argument (step 0), an out-parameter
written by Rust, a buffer filled by Rust and read back, a read-only slice summed by Rust, two aliased pointers into one
array seeing each other's writes, a declared `len` too large (interpreter error; compiled is undefined behavior, so
asserted on the interpreter only), a retaining extern refused by its declaration, a returned handle passed back to a
second extern, a forged handle refused, a `--sandbox` run denied and an `ffi`-granted run allowed, and a `Vec<f32>`
consumed by value.

### Kill criteria (added)
A bridged result that differs from the compiled one for any step above removes that step rather than special-casing it.
The scratch-buffer copy must stay under 10 µs per call for buffers up to 4 KiB and under 10 ms for buffers up to
64 KiB, measured per call and not per run; larger buffers are documented as copied per call.
