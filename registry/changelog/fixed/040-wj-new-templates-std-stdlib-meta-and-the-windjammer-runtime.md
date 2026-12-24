- `wj new` templates, `std/`, `stdlib_meta/` and the `windjammer-runtime` crate are embedded in the binary; an installed
  `wj` no longer reads them from the cwd or the checkout it was built from (`src/embedded_assets.rs`). Runtime
  discovery order: explicit flag/`WINDJAMMER_RUNTIME_PATH`, `wj.toml` path dependency, embedded copy.
