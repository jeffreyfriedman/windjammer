//! The header that marks a module root as output of the compiled build.
//!
//! Every writer of a `mod.rs` starts the file with [`GENERATED_MOD_RS_HEADER`], and [`is_generated_mod_rs`] is the only
//! reader, so a writer and the check cannot drift apart (`build_utils/generated_header_tests.rs` runs the writers). The
//! text is also in files already checked in, so changing it means those files stop being recognized (pinned below).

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

    /// Files packages already have checked in: the literal text, so a reworded constant fails here.
    #[test]
    fn files_already_checked_in_stay_recognized() {
        assert!(is_generated_mod_rs(
            "// Auto-generated mod.rs by Windjammer CLI\n// This file declares all generated Windjammer modules\n\npub mod versioning;\n"
        ));
        assert!(is_generated_mod_rs(
            "// Auto-generated mod.rs by Windjammer\n\npub mod versioning;\n"
        ));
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
