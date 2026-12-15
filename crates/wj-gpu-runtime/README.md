# wj_gpu (crates/wj-gpu-runtime)

Headless GPU runtime: `Device` over a `Backend` trait (plain data only), a test-only fake CPU backend, and the real
wgpu backend (`src/wgpu_backend.rs`, a private module reached through `Device::open`, the only file that names wgpu
types). Served to Windjammer programs through the surface `wj_gpu.wji` and used by the ecosystem package `packages/wj-gpu`.

Every size a caller supplies is checked in `Device` (checked arithmetic, the backend's limits), so no input panics and
both backends inherit the checks.

Tests run on the fake: `cargo test -p wj_gpu --no-default-features`. They check the shared device logic; the design
gates that need a real GPU (G2, G3, G4, G11) are still open. See VERIFY.md for the table and the mutation checks.
