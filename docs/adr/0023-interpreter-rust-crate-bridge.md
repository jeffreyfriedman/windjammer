---
status: proposed
last_verified: 5809fb56e863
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
`&str` is already carried (`abi_of` maps `&string`-like references to `Abi::Str`); it only needs a test. Call sites take
four shapes: `f(&mut x)` for a local scalar (out-parameter), `f(arr.as_mut_ptr(), n)` / `f(arr.as_ptr(), n)` for an array
buffer, `let (ptr, len) = string_to_ffi(s)` (a user helper returning a `(*const u8, usize)` pair), and a returned
`*const f32` into memory the Rust side owns.

### Decision
**The interpreter never holds a machine address of its own memory.** A pointer into interpreted data is a *borrow token*
(which array or place, which offset, element type), resolved when a call happens. Only the bridge call turns a token
into an address, and only for the length of that call.

1. **Buffer lifetime is the call.** For each pointer argument the host (not the shim) allocates a typed, aligned scratch
   buffer, copies the array elements in, passes its address, and frees it when the call returns. A pointer kept in a
   variable and used by a later call works, because the token is resolved again at that call, over the array's contents
   then. A pointer is never valid across calls on the Rust side: Rust that stores the pointer (a retained `*const u8`)
   reads freed memory, exactly as it would after the caller's array moved; this is the same contract as the compiled
   path and is documented, not detected.
2. **Write-back for `*mut T` and out-references.** After the call, the scratch contents are copied back into the array
   range or the place the token names, in parameter order. `&mut x` of a local scalar is a one-element buffer written
   back into `x`. `&T` is treated like `*mut T` when the argument is a place (`out_x: &f32`), because the C ABI cannot
   tell them apart and the compiled path lets the callee write through it. `*const T` is copied in and never written back.
3. **Length.** The buffer is the whole array from the token's offset. When the signature has a length parameter next to
   the pointer (`ptr, len`), a `len` larger than the elements available is a runtime error naming the extern and both
   numbers (the compiled path would read out of bounds); a smaller `len` passes the full buffer and the callee reads
   fewer. Two pointer arguments into the same array get separate buffers and are written back in parameter order (last
   write wins); the case is documented, not refused.
4. **`*const T` returned by an extern** (`animation_player_get_bone_matrices`) is a *foreign pointer*: an opaque
   `usize`-typed value the interpreter can store, compare to null and pass back into an extern, and nothing else. The
   interpreter does not borrow the Rust memory (Rust may free or move it at its next call) and does not dereference it. A
   program that reads through it fails with a diagnostic saying a foreign pointer cannot be read in the interpreter. If
   a real program needs the contents, the follow-up is an explicit copy-out (`ffi::read_f32(ptr, n)`-style, copy at the
   moment of the call), never a live view. Copy-out, not borrow, is the rule: a borrowed view would turn a Rust-side free
   into interpreter undefined behavior.
5. **`Vec<f32>` by value** is copied in as `(ptr, len)` and the *shim* builds a fresh owned `Vec<f32>` from the buffer
   and passes it (as the shim already does for `FfiString`), so the callee owns its argument and nothing of the
   interpreter's memory is shared. The declared Rust type is the compiled path's, unchanged.
6. **Structs behind a pointer** (`*const GpuVertex`) are not in this step: they need a generated `#[repr(C)]` mirror
   with C alignment. They stay rejected by name until a program that needs them is in front of us.
7. **Element types** are the scalars the bridge carries (`u8 u16 u32 u64 i8 i16 i32 i64 f32 f64 usize isize bool`), and
   `*mut u8` / `*const u8` also accept a string's bytes (the `string_to_ffi` shape).

### Interpreter surface this needs
`&mut x` of a place as an argument (exists for ordinary calls), `Array::as_ptr()` / `as_mut_ptr()` and `String::as_ptr()`
returning a borrow token (these methods are known to the checker but not run by the interpreter; `String.as_ptr` is the
WJ0015 gap), tuples of `(*const u8, usize)` as ordinary values, and raw-pointer types (`*const T`, `*mut T`) accepted in
`abi_of`. `WjVal` gains tag 5, a buffer: `ptr`/`len` are the host scratch buffer and element count, `i` carries the
element kind and a mutable bit. The shim casts `a[i].ptr` to `*const T` / `*mut T`; no copying in the shim, so the library
stays one uniform signature per extern.

### Order of work
(1) `&mut x` and `&T` scalar out-parameters (the 29 declarations with `*mut f32`/`*mut i32`/`*mut u64`/`&f32`
cover most of physics and particles); (2) array buffers with `as_ptr` / `as_mut_ptr` and length checks; (3) foreign
pointers returned from externs; (4) `Vec<f32>`; (5) structs only on demand.

### Tests
Each step gets a bridged fixture (`tests/interpreter_projects_test.rs` `host_bridge_*`) with a small Rust file next to
the program, run `--interpret` and `--compiled` with identical output: an out-parameter written by Rust, a buffer
filled by Rust and read back, a read-only slice summed by Rust, a too-long `len` (interpreter error, compiled
undefined behavior, so asserted on the interpreter only), a returned pointer passed back to a second extern, and a
`Vec<f32>` consumed by value.

### Kill criteria (added)
A bridged result that differs from the compiled one for any step above removes that step rather than special-casing
it. The scratch-buffer copy must stay under the 10 ms cached-call budget for buffers up to 64 KiB; larger buffers are
documented as copied per call.
