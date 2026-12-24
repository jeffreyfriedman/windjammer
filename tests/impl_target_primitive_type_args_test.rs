#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! The type arguments of an impl target name Windjammer primitives too: `impl<V> Reg<int, V>` is
//! `impl<V> Reg<i64, V>` in Rust, as `impl int` is `impl i64`.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

/// The Rust a library build of `source` generates (`lib.rs`).
fn generated(source: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("lib.wj"), source).unwrap();
    let out = tmp.path().join("gen");
    let build = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            src.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--library",
            "--no-cargo",
            "--module-file",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "library build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    fs::read_to_string(out.join("lib.rs")).unwrap_or_default()
}

#[test]
fn an_impl_target_with_primitive_type_arguments_emits_rust_primitives() {
    let rs = generated(
        "pub struct Reg<K, V> {\n    pub key: K,\n    pub val: V,\n}\n\nimpl<V> Reg<int, V> {\n    pub fn key_of(self) -> int {\n        self.key\n    }\n}\n\nimpl<V> Reg<string, V> {\n    pub fn name_of(self) -> string {\n        self.key\n    }\n}\n",
    );
    assert!(rs.contains("impl<V> Reg<i64, V>"), "int was emitted as written:\n{rs}");
    assert!(rs.contains("impl<V> Reg<String, V>"), "string was emitted as written:\n{rs}");
    assert!(!rs.contains("Reg<int") && !rs.contains("Reg<string"), "{rs}");
}

#[test]
fn nested_primitive_type_arguments_in_an_impl_target_are_mapped_too() {
    let rs = generated(
        "pub struct Reg<K, V> {\n    pub key: K,\n    pub val: V,\n}\n\nimpl<V> Reg<Vec<float>, V> {\n    pub fn size(self) -> int {\n        1\n    }\n}\n",
    );
    assert!(rs.contains("impl<V> Reg<Vec<f64>, V>"), "{rs}");
}

#[test]
fn a_map_type_argument_in_an_impl_target_is_rendered_as_the_field_type_is() {
    let rs = generated(
        "pub struct Reg<K, V> {\n    pub key: K,\n    pub val: V,\n}\n\npub struct Holder {\n    pub table: Map<string, int>,\n}\n\nimpl<V> Reg<Map<string, int>, V> {\n    pub fn size(self) -> int {\n        1\n    }\n}\n",
    );
    assert!(rs.contains("pub table: HashMap<String, i64>"), "field type changed:\n{rs}");
    assert!(rs.contains("impl<V> Reg<HashMap<String, i64>, V>"), "impl target was not rendered like the field:\n{rs}");
    assert!(!rs.contains("Map<string"), "{rs}");
}
