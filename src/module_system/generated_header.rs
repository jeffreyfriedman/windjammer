//! The header that marks a module root as output of the compiled build.
//!
//! Every writer of a `mod.rs` starts the file with [`GENERATED_MOD_RS_HEADER`], and [`is_generated_mod_rs`] is the only
//! reader, so a writer and the check cannot drift apart. The text is also in files already checked in, so changing it
//! means those files stop being recognized (pinned by a test below).

/// How every `mod.rs` the compiled build writes begins. A writer may add more on the same line (`.. CLI`).
pub const GENERATED_MOD_RS_HEADER: &str = "// Auto-generated mod.rs by Windjammer";

/// How the crate root the compiled build writes begins, when that root is a `lib.rs`.
pub const GENERATED_LIB_RS_HEADER: &str = "// Auto-generated lib.rs by Windjammer";

/// Whether a `mod.rs` is output of the compiled build (it begins with the header the build writes), not hand-written Rust.
pub fn is_generated_mod_rs(content: &str) -> bool {
    content.starts_with(GENERATED_MOD_RS_HEADER)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        crate::build_utils::generate_mod_file(tmp.path()).unwrap();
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
            crate::build_utils::generate_nested_module_structure(&source, &output).unwrap();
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
        crate::build_utils::generate_nested_module_structure(&source, &output).unwrap();
        let text = fs::read_to_string(output.join("lib.rs")).unwrap();
        assert!(text.starts_with(GENERATED_LIB_RS_HEADER), "{text}");
    }

    /// Files packages already have checked in: the literal text, so a reworded constant fails here.
    #[test]
    fn files_already_checked_in_stay_recognized() {
        assert!(is_generated_mod_rs(
            "// Auto-generated mod.rs by Windjammer CLI\n// This file declares all generated Windjammer modules\n\npub mod versioning;\n"
        ));
        assert!(is_generated_mod_rs("// Auto-generated mod.rs by Windjammer\n\npub mod versioning;\n"));
    }

    #[test]
    fn a_hand_written_mod_rs_is_not_generated() {
        for text in [
            "",
            "pub mod a;\n",
            "//! hand-written\npub mod a;\n",
            "// Module declarations\npub mod a;\n",
            "// Module declarations (auto-discovered)\npub mod a;\n",
            "// Auto-generated mod.rs\npub mod a;\n",
            "//! Replaces the file that began `// Auto-generated mod.rs by Windjammer`.\npub mod a;\n",
        ] {
            assert!(!is_generated_mod_rs(text), "{text}");
        }
    }
}
