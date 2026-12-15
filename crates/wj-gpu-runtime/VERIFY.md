# wj_gpu runtime verify

Run on a build slot (slot2.sh, private target); never bare cargo.
Moved here from the ecosystem package `packages/wj-gpu` (owner decision 2026-12-05); also add
`crates/wj-gpu-runtime` to the allowed rust-interop crates list wherever it is gated.

## Commands
1. `cargo test -p wj_gpu --no-default-features` : fake-backend gates. Expected 6 test binaries, 0 failed
   (g2_adapter 8, g3_validation 9, g4_readback 6, g6_boundary 3, g11_golden_compute 4, lifetime 5).
2. `cargo build -p wj_gpu --locked` : default features, compiles `wgpu_backend.rs` against wgpu 29.0.4.
3. `cargo clippy -p wj_gpu --all-targets --locked -- -D warnings` : default features, zero warnings. Repeat with `--no-default-features`.
4. `sh scripts/verify-wj-gpu-runtime.sh` runs commands 2 and 3 as one gate (CI: `scripts/ci/jobs/gpu.steps`, step `wj-gpu-runtime`);
   `sh scripts/verify-wj-gpu-runtime.sh --self-test` plants `InstanceDescriptor::default()` and requires the gate to go red (step `wj-gpu-runtime-selftest`).
Commands 2 and 3 are required because the fake-backend tests never compile the wgpu path. `Cargo.lock` is committed and `--locked` enforces it.

## Mutation checks (each must turn a named test red; revert after)
- G2: `adapter.rs` `check_adapter` returns `Ok(())` first -> g2 software tests fail.
- G3: `formats.rs` `parse_enum` returns the first entry instead of `Err` -> g3 unknown-format tests fail.
- G4: `readback.rs` returns `img.data.clone()` -> g4 width-65 and padding tests fail.
- G6: add `use wgpu::Device;` to `device.rs` -> `only_the_wgpu_backend_file_names_wgpu` fails.
- G11: `fake.rs` `i as u32` -> `(i + 1) as u32` -> `iota_matches_the_golden` fails.
- Lifetime: `device.rs` remove `slot.generation += 1` -> `a_reused_slot_does_not_resurrect_the_old_handle` fails.

## Not done
- `wgpu_backend.rs` implements adapter selection only; other calls return "not wired yet".
- The fake runs built-ins by entry name (`iota_u32`, `double_u32`); render passes only apply clears.
- `wj_gpu.wji` is a draft (see the ecosystem package VERIFY.md).
