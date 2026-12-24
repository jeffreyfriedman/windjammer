//! Dependency lines shared by the Cargo manifests the compiler generates. The native emitters
//! (`file_compiler`, `cargo_integration`), the manifest builders in `cargo_toml` and the WASM backend all
//! take them from here, so one edit changes every generated crate. It lives in `codegen` (layer `backend`)
//! because `codegen::wasm` emits a manifest too and may not import the driver-layer `cargo_toml`.
//! `tests/serde_json_dep_single_source_test.rs` fails on any other `serde_json =` literal in `src/`.

/// The `serde_json` dependency of every generated crate. `float_roundtrip` makes serde_json's number parser
/// correctly rounded, so a JSON f64 decodes to the same bits in compiled code as in the interpreter.
pub(crate) const SERDE_JSON_DEP: &str = r#"serde_json = { version = "1.0", features = ["float_roundtrip"] }"#;

/// `web-sys` features of browser/WASM builds, one quoted name per line (embedded in a `features = [...]` list).
const WEB_SYS_CARGO_FEATURES: &str = r#"    "Document",
    "Element",
    "HtmlElement",
    "Node",
    "Text",
    "Window",
    "Event",
    "MouseEvent",
    "KeyboardEvent","#;

/// The `[dependencies]` lines every generated wasm-bindgen crate starts with, each ending in a newline.
pub(crate) fn wasm_bindgen_dependencies() -> String {
    format!(
        "wasm-bindgen = \"0.2\"\n\
         wasm-bindgen-futures = \"0.4\"\n\
         serde-wasm-bindgen = \"0.6\"\n\
         web-sys = {{ version = \"0.3\", features = [\n{WEB_SYS_CARGO_FEATURES}\n] }}\n\
         js-sys = \"0.3\"\n\
         serde = {{ version = \"1.0\", features = [\"derive\"] }}\n\
         {SERDE_JSON_DEP}\n\
         console_error_panic_hook = \"0.1\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parsed `serde_json` entry of a manifest's `[dependencies]` enables `float_roundtrip`.
    pub(crate) fn assert_serde_json_float_roundtrip(manifest: &str) {
        let doc: toml::Value = toml::from_str(manifest).unwrap_or_else(|e| panic!("not TOML: {e}\n{manifest}"));
        let dep = doc.get("dependencies").and_then(|d| d.get("serde_json")).unwrap_or_else(|| panic!("no serde_json dependency:\n{manifest}"));
        let features: Vec<&str> = dep.get("features").and_then(|f| f.as_array()).map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
        assert!(features.contains(&"float_roundtrip"), "serde_json without float_roundtrip:\n{manifest}");
    }

    #[test]
    fn serde_json_dep_enables_float_roundtrip() {
        assert_serde_json_float_roundtrip(&format!("[dependencies]\n{SERDE_JSON_DEP}\n"));
    }

    #[test]
    fn wasm_bindgen_dependencies_parse_and_carry_float_roundtrip() {
        assert_serde_json_float_roundtrip(&format!("[dependencies]\n{}", wasm_bindgen_dependencies()));
    }
}

#[cfg(test)]
pub(crate) use tests::assert_serde_json_float_roundtrip;
