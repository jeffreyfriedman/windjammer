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
| G2 adapter refusal | Real-stack check in place: `real_only::open_refuses_what_only_the_test_switch_admits` (Linux lane, lavapipe only: `Device::open` is `Err` naming llvmpipe) plus the policy unit tests in `fake_g2_adapter_policy` | closes once the lane step `wj-gpu-real-lavapipe` has run green on trunk |
| G3 compute golden | OPEN. Real-adapter check in place: `conformance::on_real::compute_golden_434k` doubles 434,000 u32 over 6,782 workgroups and requires `read_buffer` bit-equal to the CPU result (green on the M5 Metal run of #96). The design asks for 434k structs (the strand points, vec4 f32); the case uses u32 scalars. Validation and no-panic checks run in `fake_g3_validation` | dispatch over 434k structs on a real GPU, `read_buffer` bit-equal to a CPU reference |
| G4 render golden | OPEN. Real-adapter check in place: `conformance::real_only::draw_indexed_37x23_into_three_targets` draws one indexed triangle over 37x23 rgba32float + r32uint + depth32float and reads every texel back tight (green on the M5 Metal run of #96). Every pixel gets the same value, so it checks the targets and the row-padding strip but not exact IDs and depth at known pixels. The padding strip also runs in `fake_g4_readback_padding` | `draw_indexed` into 37x23 r32uint + rgba32float + depth32float on a real GPU, exact IDs and depth at known pixels |
| G5 precise math | OPEN: both patches carried (naga, wgpu-hal Metal), W1 hardware verdict pending | `VERIFY-metal-precise.sh` PASS on a Mac with a hardware Metal GPU (see W1/W5 below) |
| G6 no leak | CLOSED here: `g6_boundary` scans the whole public surface and the `.wji`, with self-tests and mutants | n/a |
| G11 equivalence | OPEN (`fake_g11_stand_in` is a stand-in: the fake computes its own golden) | each golden runs interpreted and compiled with equal outputs (ADR-0022) |

The wgpu path (`src/wgpu_backend.rs`) implements every `Backend` operation: buffers (aligned and read-modify-write
writes), textures, padded readback, shaders, compute and render pipelines, pass submission, release, and `caps()`
(shader-f16, shader-f64, shader-int64, timestamp query, limits). Each operation runs inside wgpu error scopes; device loss
and validation errors become `Err` strings, never panics. `Device::take_fault` says whether the last `Err` was a lost
device, a wait past `Device::set_wait_limit` or an out-of-memory (the GPU worker's watchdog needs all three).
`Device::list_adapters` and `Device::open` take their adapters from one function (`candidate_adapters`), so the index
`pick_adapter` gives for the listing is the adapter `open` takes. `tests/conformance.rs` runs one set of cases against the fake
(`on_fake::*`) and against the real adapter (`on_real::*`, plus `real_only::*`). With `WJ_REQUIRE_GPU=1` a missing
adapter FAILS those tests; without it they print SKIP. Real-adapter results are recorded in the PR that wired the path.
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
6. `WJ_REQUIRE_GPU=1 cargo test -p wj_gpu --locked --test conformance --test real_lifecycle` : real-adapter conformance and the
   device lifecycle (needs a GPU outside a sandbox that hides Metal).
7. GPU-less machines: `WJ_REQUIRE_GPU=1 cargo test -p wj_gpu --locked --features software-adapter-for-tests --test conformance --test real_lifecycle`
   (debug only; `--release` with the feature is a compile error). The test switch `Device::open_allowing_software` takes the
   software adapter (lavapipe, `apt install mesa-vulkan-drivers`) when there is no hardware one, so the whole wgpu path runs.
   Linux CI lane steps `lavapipe` and `wj-gpu-real-lavapipe` (`scripts/ci/jobs/gpu.steps`).
8. `sh scripts/verify-wj-gpu-mutations.sh --real` : the real-path mutants below, built as in command 7. One lane step each
   (`wj-gpu-mutant-<id>`).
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
| backends | `list_adapters` enumerates `Backends::all()` itself instead of taking `candidate_adapters` | `g6_boundary::adapter_listing_and_open_enumerate_the_same_backends` |

Real-path mutants (`--real`; an adapter is required, lavapipe on the Linux lane). They are read through debug-only
counters in `wgpu_backend.rs` (`Device::lifecycle_counters`: instances created, devices created and destroyed, and
lifecycle entries made without the lock), so they fail on any driver, not only the NVIDIA one whose races motivated the fixes.

| id | planted bug | test that goes red |
|---|---|---|
| lifecycle-drop | `Drop for WgpuBackend` does not take the lifecycle lock (Colab job 43) | `real_lifecycle::devices_are_created_and_destroyed_under_the_lifecycle_lock` |
| lifecycle-open | `open` does not take the lifecycle lock (job 43) | same |
| instance-per-open | each open creates its own instance (job 42) | `real_lifecycle::every_open_shares_one_instance` |
| device-leak | Drop never runs `ManuallyDrop::drop` on the queue and device | `real_lifecycle::eight_devices_dropped_at_once_are_all_destroyed` |
| open-admits-software | `Device::open` takes the test switch | `conformance::real_only::open_refuses_what_only_the_test_switch_admits` (killed only where the only adapter is software) |

## Not done (tracked)
- The fake runs only registered programs (`FakeBackend::with_shader`); render passes only apply clears. It is test-only and is not on the `.wji`.
- `Device::open(precise_math)` of the design. The naga FMA patch is carried in `third_party/naga-29.0.4-precise` through
  `[patch.crates-io]`, and `supports_precise_math` stays `false` until the W1 probe has passed on hardware.
  The test-adapter switch (owner 2026-12-07) is in: feature `software-adapter-for-tests`, a compile error outside debug
  builds. So is `noncompliant-adapter-for-tests`, which also lists non-conformant drivers (Mesa dzn), under the same rule.
- Software adapters are still recognized partly by name; the design wants `DeviceType::Cpu` plus vendor/device ids.
- `Device` does not yet validate a pass against its pipeline (color target count and formats, the depth target's
  render-target flag). On the real backend wgpu's validation reports a mismatch and the error scopes turn it into `Err`;
  the fake does not check it.
- An automated test that opens a real hardware adapter (needs a hardware GPU lane; the Linux lane is lavapipe).
- `wj_gpu.wji` is a draft: the `&Handle` versus by-value question is unreconciled.

## W1/W5: Metal fast math probe and precise-math patch
`./VERIFY-metal-precise.sh` at the repo root (built, not yet run on a hardware Metal GPU). Probe: `tests/w1_fastmath_probe.rs`.
Patch: `third_party/wgpu-hal-29.0.4-metal-precise` (full crate copy; diff in `third_party/wgpu-hal-metal-precise.patch`),
carried through the workspace `[patch.crates-io]`, so every build of the workspace uses it. The patch is carried locally, not filed upstream (owner decision).
