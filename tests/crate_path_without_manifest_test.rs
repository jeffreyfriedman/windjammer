//! A `use crate::module::..` in a file with no `wj.toml` above it: nothing marks the crate root, so `crate::` means the
//! file's own directory and the module is not there. `wj check` and the interpreter both say so, instead of the interpreter
//! binding the path to nothing and failing later with "looked up on a function" at the first use of the name.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const TYPES: &str = "pub enum ShaderFile {\n    VoxelCloudVolume,\n    Other,\n}\n\nimpl ShaderFile {\n    pub fn to_path(self) -> string {\n        match self {\n            ShaderFile::VoxelCloudVolume => \"clouds_voxel.wjsl\",\n            ShaderFile::Other => \"other.wjsl\",\n        }\n    }\n}\n";
const TEST: &str = "use crate::rendering::graph::ShaderFile\n\npub fn test_registered() {\n    let path = ShaderFile::VoxelCloudVolume.to_path()\n    assert(path.contains(\"clouds_voxel\"), \"bad path\")\n}\n";

fn project(dir: &Path, manifest: bool) {
    fs::create_dir_all(dir.join("src/rendering")).unwrap();
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::write(dir.join("src/rendering/types.wj"), TYPES).unwrap();
    fs::write(dir.join("src/rendering/graph.wj"), "pub use crate::rendering::types::ShaderFile\n").unwrap();
    fs::write(dir.join("src/rendering/mod.wj"), "pub mod types\npub mod graph\n").unwrap();
    fs::write(dir.join("src/lib.wj"), "pub mod rendering\n").unwrap();
    fs::write(dir.join("tests/cloud_test.wj"), TEST).unwrap();
    if manifest {
        fs::write(dir.join("wj.toml"), "[package]\nname = \"gc\"\nversion = \"0.1.0\"\n").unwrap();
    }
}

fn run(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(WJ).args(args).arg("tests/cloud_test.wj").current_dir(dir).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn check_says_no_manifest_marks_the_crate_root() {
    let d = tempfile::tempdir().unwrap();
    project(d.path(), false);
    let (ok, text) = run(d.path(), &["check"]);
    assert!(!ok, "{text}");
    assert!(text.contains("WJ0006") && text.contains("no wj.toml marks the crate root") && text.contains("`rendering`"), "{text}");
}

#[test]
fn the_interpreter_says_the_same_before_running_anything() {
    let d = tempfile::tempdir().unwrap();
    project(d.path(), false);
    let (ok, text) = run(d.path(), &["test", "--interpret"]);
    assert!(!ok, "{text}");
    assert!(text.contains("no wj.toml marks the crate root") && text.contains("`rendering`"), "{text}");
    assert!(!text.contains("looked up on a function"), "the misleading message is gone: {text}");
}

#[test]
fn with_a_manifest_the_same_files_check_and_pass() {
    let d = tempfile::tempdir().unwrap();
    project(d.path(), true);
    let (ok, text) = run(d.path(), &["check"]);
    assert!(ok, "{text}");
    let (ok, text) = run(d.path(), &["test", "--interpret"]);
    assert!(ok && text.contains("1 passed"), "{text}");
}

#[test]
fn a_crate_path_to_a_sibling_file_or_a_root_item_is_not_reported() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir_all(d.path().join("tests")).unwrap();
    fs::write(d.path().join("tests/local.wj"), "pub fn answer() -> i64 {\n    42\n}\n").unwrap();
    fs::write(d.path().join("tests/cloud_test.wj"), "use crate::local::answer\nuse crate::Color::Red\n\nenum Color {\n    Red,\n}\n\npub fn test_it() {\n    assert(answer() == 42, \"answer\")\n}\n").unwrap();
    let (_, text) = run(d.path(), &["check"]);
    assert!(!text.contains("no wj.toml marks the crate root"), "{text}");
}

#[test]
fn two_missing_modules_are_two_diagnostics() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir_all(d.path().join("tests")).unwrap();
    fs::write(d.path().join("tests/cloud_test.wj"), "use crate::rendering::graph::ShaderFile\nuse crate::physics::world::World\n\npub fn test_it() {}\n").unwrap();
    let (ok, text) = run(d.path(), &["check"]);
    assert!(!ok, "{text}");
    assert!(text.contains("`crate::rendering::graph::ShaderFile`") && text.contains("`crate::physics::world::World`"), "{text}");
}
