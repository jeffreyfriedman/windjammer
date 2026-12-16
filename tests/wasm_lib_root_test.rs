//! `wj build --target wasm` of a program plus support modules must name the real crate root in `[lib] path`, never a
//! support module such as `ffi.rs`. The root is decided by the crate graph (the one file no sibling declares with
//! `mod <stem>;` or reaches as `crate::<stem>`), not by file name or directory order. Native library-only builds share
//! the same function.

use std::path::Path;
use std::process::Command;

/// Source dir with `use_crate_path_test.wj` (`use crate::ffi`) plus `ffi.wj`.
fn write_sources(dir: &Path) {
    let program = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/use_crate_path_test.wj")).unwrap();
    std::fs::write(dir.join("use_crate_path_test.wj"), program).unwrap();
    std::fs::write(dir.join("ffi.wj"), "pub fn ffi_ready() -> bool {\n    true\n}\n").unwrap();
}

fn lib_path_of(manifest: &str) -> String {
    let doc: toml::Value = toml::from_str(manifest).expect("Cargo.toml parses");
    doc["lib"]["path"].as_str().expect("[lib] path").to_string()
}

#[test]
fn wasm_build_names_the_program_not_a_support_module_as_the_lib_root() {
    let src = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    write_sources(src.path());
    let run = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", "--target", "wasm", "--no-cargo", "--output"])
        .arg(out.path())
        .arg(src.path())
        .output()
        .expect("run wj");
    let log = format!("{}\n{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success(), "wj build --target wasm failed:\n{log}");

    // The WASM path writes no `mod ffi;` anywhere (a separate gap); the program's `use crate::ffi` alone must still
    // single it out as the root.
    let program = std::fs::read_to_string(out.path().join("use_crate_path_test.rs")).expect("program emitted");
    assert!(program.lines().any(|l| l.trim().starts_with("use crate::ffi")), "program reaches ffi by crate path:\n{program}");
    let manifest = std::fs::read_to_string(out.path().join("Cargo.toml")).expect("Cargo.toml written");
    assert_eq!(lib_path_of(&manifest), "use_crate_path_test.rs", "[lib] path must be the crate root, not ffi.rs:\n{manifest}");
}
