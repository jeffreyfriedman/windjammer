# wj_gpu runtime verify

Run each build and test with a private cargo target (a shared target can be wiped by another job).
Moved here from the ecosystem package `packages/wj-gpu` (owner decision 2026-12-05); also add
`crates/wj-gpu-runtime` to the allowed rust-interop crates list wherever it is gated.

## What these tests are, and which design gates are still open
The tests run on the fake backend (CPU memory, no GPU). Their names say so: `fake_g*` files check the shared `Device`
logic (validation, readback padding, handle bookkeeping) through the fake. They do NOT close the design gates of
`design/wj-gpu.md` section 6, which need a real adapter:

| Design gate | Status | What closes it |
|---|---|---|
| G2 adapter refusal | OPEN (policy unit-tested in `fake_g2_adapter_policy`) | Linux CI with lavapipe only: `Device::open` is `Err` naming llvmpipe/lavapipe |
| G3 compute golden | OPEN (validation and no-panic checks run in `fake_g3_validation`) | dispatch over 434k structs on a real GPU, `read_buffer` bit-equal to a CPU reference |
| G4 render golden | OPEN (padding strip runs in `fake_g4_readback_padding`) | `draw_indexed` into 37x23 r32uint + rgba32float + depth32float on a real GPU |
| G5 precise math | OPEN: both patches carried (naga, wgpu-hal Metal), W1 hardware verdict pending | `VERIFY-metal-precise.sh` PASS on a Mac with a hardware Metal GPU (see W1/W5 below) |
| G6 no leak | CLOSED here: `g6_boundary` scans the whole public surface and the `.wji`, with self-tests and mutants | n/a |
| G11 equivalence | OPEN (`fake_g11_stand_in` is a stand-in: the fake computes its own golden) | each golden runs interpreted and compiled with equal outputs (ADR-0022) |

The wgpu path (`src/wgpu_backend.rs`) wires adapter selection, limits, the native-f64 flag and compute (storage and
uniform buffers, upload, readback, WGSL shaders, compute pipelines and passes, error scopes, bounded waits); textures and
render passes still return "not wired yet". Closing G2-G4 and G11 still needs runs on a real adapter. `Device::open` and
`list_adapters` enumerate the same backend set (`backends()` in `wgpu_backend.rs`), so the index `pick_adapter` gives
for `list_adapters()` is the adapter `open` takes.
Handle lifetime (`lifetime.rs`, plus the unit tests in `src/device.rs`) tests real `Device` code and is not fake-specific.

## Commands
1. `cargo test -p wj_gpu --no-default-features --locked` : fake-level tests plus G6 and lifetime. Test binaries: lib (unit),
   fake_g2_adapter_policy, fake_g3_validation, fake_g4_readback_padding, g6_boundary, fake_g11_stand_in, lifetime.
   CI step `wj-gpu-runtime-tests` (`scripts/ci/jobs/gpu.steps`); it needs no GPU.
2. `cargo build -p wj_gpu --locked` : default features, compiles `wgpu_backend.rs` against wgpu 29.0.4.
3. `cargo clippy -p wj_gpu --all-targets --locked -- -D warnings` : default features, zero warnings. Repeat with `--no-default-features`.
4. `sh scripts/verify-wj-gpu-runtime.sh` runs commands 2 and 3 as one gate (CI step `wj-gpu-runtime`);
   `sh scripts/verify-wj-gpu-runtime.sh --self-test` first requires the unplanted gate green, then plants
   `InstanceDescriptor::default()` and requires red on that call (step `wj-gpu-runtime-selftest`).
5. `sh scripts/verify-wj-gpu-mutations.sh` plants every mutant below and requires each named test to go red by its own
   assertion (a compile error does not count), after first requiring the unmutated test green with at least one test run.
   CI runs one step per mutant (`wj-gpu-mutant-<id>`, `sh scripts/verify-wj-gpu-mutations.sh <id>`). `--list` prints the ids.
Commands 2 and 3 are required because the fake-backend tests never compile the wgpu path. `Cargo.lock` is committed and `--locked` enforces it.

## Mutants (each must turn its named test red; the script restores the file)
| id | planted bug | test that goes red |
|---|---|---|
| g2 | `check_adapter` returns `Ok(())` first | `fake_g2_adapter_policy::software_drivers_are_refused_by_name` |
| g3 | `parse_enum` returns the first entry instead of `Err` | `fake_g3_validation::unknown_texture_format_lists_accepted` |
| g4 | `strip_row_padding` returns the padded bytes | `fake_g4_readback_padding::width_65_rgba8_round_trips_tight` |
| g6 | `#[cfg(feature = "wgpu-backend")] pub fn raw(&self) -> &wgpu::Device` in `device.rs` (compiles under both feature sets) | `g6_boundary::no_gpu_library_name_in_the_public_api_or_the_wji` |
| g6-backend | a public accessor returning a wgpu type in `wgpu_backend.rs` | same |
| g6-wji | a wgpu type on the `.wji` | same |
| g6-pubmod | `wgpu_backend` made a public module | `g6_boundary::the_wgpu_backend_module_is_private` |
| g11 | the iota program is off by one | `fake_g11_stand_in::fake_iota_matches_the_cpu_reference` |
| lifetime | release does not bump the generation | `lifetime::a_reused_slot_does_not_resurrect_the_old_handle` |
| range | `Device` drops its buffer range check | `fake_g3_validation::device_range_checks_do_not_depend_on_the_backend` |
| overflow | `offset + len` wraps | `fake_g3_validation::buffer_offset_plus_len_overflow_is_an_error` |
| rowmul | row bytes multiply without a check | `fake_g4_readback_padding::row_arithmetic_overflow_is_an_error_not_a_panic` |
| threads | the fake's dispatch thread count stops checking its third multiply | `fake_g3_validation::dispatch_thread_count_overflow_is_an_error` |
| generation | a slot at the last generation wraps instead of retiring | `device::tests::a_slot_at_the_last_generation_is_retired_not_wrapped` |
| swap | an unregistered shader maps onto a registered built-in | `fake_g3_validation::a_user_shader_is_never_replaced_by_a_built_in` |
| substring | entry points match by substring | `fake_g3_validation::entry_points_match_exactly_never_by_substring` |
| backends | `list_adapters` enumerates `Backends::all()` instead of `backends()` | `g6_boundary::adapter_listing_and_open_enumerate_the_same_backends` |

## Not done (tracked)
- Textures and render passes in `wgpu_backend.rs` (they return "not wired yet").
- The fake runs only registered programs (`FakeBackend::with_shader`); render passes only apply clears. It is test-only and is not on the `.wji`.
- `Device::open(precise_math)` of the design, and the test-adapter switch (lavapipe/WARP behind a cargo feature that release
  builds cannot contain, owner 2026-12-07). The naga FMA patch is carried in `third_party/naga-29.0.4-precise` through `[patch.crates-io]`.
- Software adapters are still recognized partly by name; the design wants `DeviceType::Cpu` plus vendor/device ids.
- wgpu validation errors must become `Err` through error scopes when the backend is wired, and each pass must be validated
  against its pipeline (color target count and formats, the depth target's render-target flag).
- An automated test that opens the real adapter and asserts hardware (needs a GPU lane).
- `wj_gpu.wji` is a draft: the `&Handle` versus by-value question is unreconciled.

## W1/W5: Metal fast math probe and precise-math patch
`./VERIFY-metal-precise.sh` at the repo root (built, not yet run on a hardware Metal GPU). Probe: `tests/w1_fastmath_probe.rs`.
Patch: `third_party/wgpu-hal-29.0.4-metal-precise` (full crate copy; diff in `third_party/wgpu-hal-metal-precise.patch`),
carried through the workspace `[patch.crates-io]`, so every build of the workspace uses it. The patch is carried locally, not filed upstream (owner decision).
