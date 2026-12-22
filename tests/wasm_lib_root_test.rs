//! A WASM build must name the real crate root in `[lib] path`, never a support module, whatever the file names and the
//! directory order. Both WASM manifest writers (`cargo_toml::generate_wasm_cargo_toml_with_config` and
//! `cargo_integration::create_wasm_cargo_toml`) take the root from one picker, `resolve_wasm_lib_path`, which decides by
//! module declaration (read with `syn`), never by name or listing order. `wj build --target wasm` writes the same
//! generated crate root (`lib.rs`, declaring every module) as a native build of the same sources.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use windjammer::compiler_config::CompilerConfig;

fn lib_path_of(manifest: &str) -> String {
    let doc: toml::Value = toml::from_str(manifest).expect("Cargo.toml parses");
    doc["lib"]["path"].as_str().expect("[lib] path").to_string()
}

/// Whether the Rust file `root` declares `module` (`mod x;` or `pub mod x;` on a line of its own).
fn declares(root: &str, module: &str) -> bool {
    root.lines()
        .any(|l| l.trim() == format!("mod {module};") || l.trim() == format!("pub mod {module};"))
}

/// Builds `src` for `target` (`None` for native) without cargo; returns the output dir and its `[lib] path`.
fn build(src: &Path, target: Option<&str>) -> (tempfile::TempDir, String) {
    let out = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wj"));
    cmd.arg("build");
    if let Some(t) = target {
        cmd.args(["--target", t]);
    }
    let run = cmd
        .args(["--no-cargo", "--output"])
        .arg(out.path())
        .arg(src)
        .output()
        .expect("run wj");
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success(), "wj build {target:?} failed:\n{log}");
    let manifest =
        std::fs::read_to_string(out.path().join("Cargo.toml")).expect("Cargo.toml written");
    let lib = lib_path_of(&manifest);
    (out, lib)
}

/// A program plus a support module whose name sorts first (`a_util` before `program`).
fn write_support_first_sources(dir: &Path) {
    std::fs::write(
        dir.join("a_util.wj"),
        "pub fn twice(x: i64) -> i64 {\n    x * 2\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("program.wj"),
        "use crate::a_util\n\npub fn run() -> i64 {\n    a_util::twice(21)\n}\n",
    )
    .unwrap();
}

/// `use_crate_path_test.wj` (`use crate::ffi`) plus `ffi.wj`, the review's original case.
fn write_ffi_sources(dir: &Path) {
    let program = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/use_crate_path_test.wj"),
    )
    .unwrap();
    std::fs::write(dir.join("use_crate_path_test.wj"), program).unwrap();
    std::fs::write(
        dir.join("ffi.wj"),
        "pub fn ffi_ready() -> bool {\n    true\n}\n",
    )
    .unwrap();
}

#[test]
fn wasm_build_names_a_root_that_declares_every_module_not_a_support_module() {
    for (write, modules, support) in [
        (
            write_support_first_sources as fn(&Path),
            ["a_util", "program"],
            "a_util.rs",
        ),
        (
            write_ffi_sources as fn(&Path),
            ["ffi", "use_crate_path_test"],
            "ffi.rs",
        ),
    ] {
        let src = tempfile::tempdir().unwrap();
        write(src.path());
        let (out, lib) = build(src.path(), Some("wasm"));
        assert_ne!(
            lib, support,
            "[lib] path must be the crate root, not the support module"
        );
        let root = std::fs::read_to_string(out.path().join(&lib)).expect("[lib] path exists");
        for module in modules {
            assert!(
                declares(&root, module),
                "crate root {lib} must declare `{module}`:\n{root}"
            );
        }
    }
}

#[test]
fn wasm_and_native_builds_name_the_same_crate_root() {
    for write in [write_support_first_sources as fn(&Path), write_ffi_sources] {
        let src = tempfile::tempdir().unwrap();
        write(src.path());
        let (_wasm_out, wasm_lib) = build(src.path(), Some("wasm"));
        let (_native_out, native_lib) = build(src.path(), None);
        assert_eq!(
            wasm_lib, native_lib,
            "WASM and native builds of the same sources must name one crate root"
        );
    }
}

/// Emitted output with no generated `lib.rs`: `program.rs` declares `a_util`, which sorts first.
fn support_first_output(dir: &Path) {
    std::fs::write(
        dir.join("a_util.rs"),
        "pub fn twice(x: i64) -> i64 {\n    x * 2\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("program.rs"),
        "pub(crate) mod a_util;\n\npub fn run() -> i64 {\n    a_util::twice(21)\n}\n",
    )
    .unwrap();
}

/// `[lib] path` written by each WASM manifest writer for `dir`, or its error.
fn wasm_lib_paths(dir: &Path) -> [Result<String, String>; 2] {
    let config = CompilerConfig::default();
    let read = |r: anyhow::Result<()>| {
        r.map_err(|e| e.to_string()).map(|()| {
            lib_path_of(
                &std::fs::read_to_string(dir.join("Cargo.toml")).expect("Cargo.toml written"),
            )
        })
    };
    let generated =
        read(windjammer::cargo_toml::generate_wasm_cargo_toml_with_config(dir, dir, &config));
    let _ = std::fs::remove_file(dir.join("Cargo.toml"));
    let created = read(windjammer::cargo_integration::create_wasm_cargo_toml(
        dir,
        &HashSet::new(),
        &config,
    ));
    let _ = std::fs::remove_file(dir.join("Cargo.toml"));
    [generated, created]
}

/// Must-fail for the shared picker: on trunk, `generate_wasm_cargo_toml` took the first file by name (`a_util.rs`) and
/// `create_wasm_cargo_toml` the first in `read_dir` order. Both writers must name the declaring file, `program.rs`.
#[test]
fn both_wasm_manifest_writers_name_the_declaring_file_when_a_support_module_sorts_first() {
    let out = tempfile::tempdir().unwrap();
    support_first_output(out.path());
    for (writer, lib) in ["generate_wasm_cargo_toml", "create_wasm_cargo_toml"]
        .into_iter()
        .zip(wasm_lib_paths(out.path()))
    {
        assert_eq!(lib.as_deref(), Ok("program.rs"), "{writer}");
    }
}

/// With two files that do not declare each other there is no root to name: both writers refuse rather than pick one
/// by name or directory order.
#[test]
fn both_wasm_manifest_writers_refuse_when_no_single_root_is_declared() {
    let out = tempfile::tempdir().unwrap();
    std::fs::write(out.path().join("a_util.rs"), "pub fn noop() {}\n").unwrap();
    std::fs::write(
        out.path().join("program.rs"),
        "// mod a_util;\npub fn run() {}\n",
    )
    .unwrap();
    for (writer, lib) in ["generate_wasm_cargo_toml", "create_wasm_cargo_toml"]
        .into_iter()
        .zip(wasm_lib_paths(out.path()))
    {
        let err = lib.expect_err(writer);
        assert!(
            err.contains("Cannot pick a single WASM library entry point"),
            "{writer}: {err}"
        );
    }
}
