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

//! Multipass `--module-file` `DirEntry.name()` links to the runtime `DirEntry::name()` (declared as in `std/fs.wj`).
//!
//! Complements `bug_std_fs_dir_entry_name_wiring_test` (single-file) with the
//! `wj-migrate` ecosystem fixture under full library multipass.

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

const MIGRATE_DIR_ENTRY: &str = include_str!("fixtures/stdlib/migrate_dir_entry_name.wj");

#[test]
fn std_fs_dir_entry_name_multipass_links_to_runtime_name() {
    let mut test = MultiFileTest::new();
    test.add_file(
        "mod.wj",
        r#"
pub mod migrate
"#,
    );
    test.add_file("migrate.wj", MIGRATE_DIR_ENTRY);

    let map = test
        .compile()
        .expect("DirEntry.name multipass compile should succeed");
    let migrate = map.get("migrate.rs").expect("migrate.rs");

    // the runtime declares `DirEntry::name()` as `std/fs.wj` does: the method is emitted as written
    assert!(migrate.contains("entry.name()"), "DirEntry.name() must be emitted as written; emitted:\n{migrate}");
    test.cargo_check()
        .expect("DirEntry.name wiring must cargo-check");
}
