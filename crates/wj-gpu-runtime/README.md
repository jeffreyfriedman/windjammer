# wj_gpu (crates/wj-gpu-runtime)

Headless GPU runtime: `Device` over a `Backend` trait (plain data only), a fake CPU backend, and the real
wgpu backend (`src/wgpu_backend.rs`, the only file that names wgpu types). Served to Windjammer programs
through the surface `wj_gpu.wji` and used by the ecosystem package `packages/wj-gpu`.

Gates (G2, G3, G4, G6, G11, handle lifetime) run on the fake: `cargo test -p wj_gpu --no-default-features`.
