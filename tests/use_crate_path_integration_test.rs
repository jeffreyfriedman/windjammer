#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

// Test that use crate:: paths are NOT transformed to use super::crate::

use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_use_crate_path_preserved() {
    let wj_code = r#"
use crate::ffi

pub struct TestStruct {
    value: int,
}
"#;

    let output_dir = PathBuf::from("./build/tests/use_crate");
    let wj_file_path = output_dir.join("use_crate_test.wj");
    let rs_file_path = output_dir.join("use_crate_test.rs");

    fs::create_dir_all(&output_dir).expect("Failed to create output directory");
    fs::write(&wj_file_path, wj_code).expect("Failed to write .wj test file");
    // `use crate::ffi` must resolve (an unresolvable `use crate::name` is WJ0006)
    fs::write(output_dir.join("ffi.wj"), "pub fn ffi_ready() -> bool {\n    true\n}\n").expect("Failed to write ffi.wj");

    // Use the wj binary from target/release, built by cargo
    let wj_binary = PathBuf::from(env!("CARGO_BIN_EXE_wj"));

    let output = Command::new(&wj_binary)
        .arg("build")
        .arg(&wj_file_path)
        .arg("--output")
        .arg(&output_dir)
        .arg("--no-cargo")
        .arg("--target")
        .arg("rust")
        .output()
        .expect("Failed to execute wj compiler");

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "Compilation failed: {}\nSTDOUT: {}\nSTDERR: {}",
            output.status, stdout, stderr
        );
    }

    let generated_rust = fs::read_to_string(&rs_file_path)
        .unwrap_or_else(|_| panic!("Failed to read generated Rust file: {:?}", rs_file_path));

    // Check that it generated "use crate::ffi;" not "use super::crate::ffi;"
    assert!(
        !generated_rust.contains("super::crate::") && (generated_rust.contains("use crate::ffi;") || generated_rust.contains("mod ffi;")),
        "Should resolve the sibling `ffi` module (never 'super::crate::').\nGenerated:\n{}",
        generated_rust
    );

    assert!(
        !generated_rust.contains("super::crate"),
        "Should NOT generate 'super::crate' (invalid Rust).\nGenerated:\n{}",
        generated_rust
    );

    fs::remove_file(&wj_file_path).ok();
    fs::remove_file(&rs_file_path).ok();
}
