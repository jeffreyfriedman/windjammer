//! The standard-library sources baked into the binary (`embedded_assets`): the runtime crate's Rust sources for the
//! scanner, and the `std/**/*.wj` texts for tooling that indexes the standard library (`wj docs`, `wj agent-index`).
//! Tooling layers read the std through this module, never through `embedded_assets` directly.

/// The runtime crate's Rust sources as `(module path relative to src/, text)`, read from the copy baked into the
/// binary (`embedded_assets`): no directory is materialized or consulted, so the scan is the same on every target,
/// from every working directory, and in the browser playground (ADR-0034).
/// `…/src/http.rs` -> `http`; `…/src/platform/native/net.rs` -> `platform::native::net`.
pub(super) fn embedded_runtime_sources() -> impl Iterator<Item = (String, &'static str)> {
    crate::embedded_assets::files(crate::embedded_assets::Asset::RuntimeCrate)
        .iter()
        .filter_map(|(rel, bytes)| {
            let inner = rel.strip_prefix("src/")?.strip_suffix(".rs")?;
            Some((inner.replace('/', "::"), std::str::from_utf8(bytes).ok()?))
        })
}

/// Every `std/**/*.wj` file as `(path relative to std/, text)`, from the copy compiled into the binary.
pub fn embedded_std_wj() -> Vec<(String, String)> {
    crate::embedded_assets::files(crate::embedded_assets::Asset::StdWj)
        .iter()
        .filter(|(p, _)| p.ends_with(".wj"))
        .map(|(p, b)| (p.to_string(), String::from_utf8_lossy(b).into_owned()))
        .collect()
}
