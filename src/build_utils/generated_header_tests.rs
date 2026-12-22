//! Every module root the compiled build writes carries the header `module_system::is_generated_mod_rs` reads.

use super::{generate_mod_file, generate_nested_module_structure};
use crate::module_system::{is_generated_mod_rs, GENERATED_LIB_RS_HEADER};
use std::fs;
use std::path::Path;

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_mod_rs_written_for_an_output_directory_is_recognized() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("versioning.rs"), "pub struct Version;\n");
    generate_mod_file(tmp.path()).unwrap();
    let text = fs::read_to_string(tmp.path().join("mod.rs")).unwrap();
    assert!(text.contains("pub mod versioning;"), "{text}");
    assert!(is_generated_mod_rs(&text), "{text}");
}

/// The nested writer: the module root of an output directory inside `src/`, and the `mod.rs` of a submodule. The
/// root is written with and without a source `mod.wj`, which are two branches of the writer.
#[test]
fn every_mod_rs_written_for_a_nested_module_tree_is_recognized() {
    for root_mod_wj in [None, Some("pub mod shapes\n")] {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("widgets_wj");
        write(&source.join("shapes/circle.wj"), "pub struct Circle {}\n");
        write(&source.join("button.wj"), "pub struct Button {}\n");
        if let Some(body) = root_mod_wj {
            write(&source.join("mod.wj"), body);
        }
        let output = tmp.path().join("src").join("widgets");
        fs::create_dir_all(&output).unwrap();
        generate_nested_module_structure(&source, &output).unwrap();
        for file in ["mod.rs", "shapes/mod.rs"] {
            let text = fs::read_to_string(output.join(file)).unwrap();
            assert!(text.contains("pub mod "), "{file}\n{text}");
            assert!(is_generated_mod_rs(&text), "{file}\n{text}");
        }
    }
}

#[test]
fn a_generated_crate_root_is_a_lib_rs_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("app");
    write(&source.join("button.wj"), "pub struct Button {}\n");
    let output = tmp.path().join("out");
    fs::create_dir_all(&output).unwrap();
    generate_nested_module_structure(&source, &output).unwrap();
    let text = fs::read_to_string(output.join("lib.rs")).unwrap();
    assert!(text.starts_with(GENERATED_LIB_RS_HEADER), "{text}");
}
