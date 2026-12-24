//! The generated `all` test list must never be reused from another source root.
//!
//! A target dir shared by several clones (a build slot) makes cargo reuse a build script's output when it
//! thinks nothing changed: the package is keyed by its workspace-relative path, and a test file added later is
//! not watched. The list holds absolute `#[path]`s, so the second clone compiled the first clone's test files
//! and its own new tests never ran. The list now records its source root, `tests/all.rs` checks it at compile
//! time, and the generator refuses files outside the crate.

#[path = "../build_support/test_modules.rs"]
mod test_modules;

use std::fs;
use std::path::Path;

fn clone_with_tests(root: &Path) {
    fs::create_dir_all(root.join("tests/common")).unwrap();
    fs::write(root.join("tests/common/test_utils.rs"), "").unwrap();
    fs::write(root.join("tests/alpha_test.rs"), "#[test] fn a() {}").unwrap();
}

fn list_for(root: &Path) -> String {
    let modules = test_modules::discover_test_modules(&root.join("tests")).unwrap();
    test_modules::render_all_tests(root, &modules).unwrap()
}

#[test]
fn a_list_written_for_another_clone_is_rejected() {
    let scratch = tempfile::tempdir().unwrap();
    let (a, b) = (
        scratch.path().join("clone_a"),
        scratch.path().join("clone_b"),
    );
    clone_with_tests(&a);
    clone_with_tests(&b);
    let list_a = list_for(&a);
    // Clone B is handed clone A's stale list: it names A's files and must be refused.
    let err = test_modules::validate_generated_list(&list_a, &b)
        .expect_err("stale list from another root accepted");
    assert!(err.contains("another source root"), "{err}");
    assert!(test_modules::validate_generated_list(&list_a, &a).is_ok());
}

/// `clone_a` is a string prefix of `clone_a2`: a list forged to name a sibling's files must not pass as inside `clone_a`.
#[test]
fn a_sibling_directory_sharing_a_name_prefix_is_not_inside_the_crate() {
    let scratch = tempfile::tempdir().unwrap();
    let (a, a2) = (
        scratch.path().join("clone_a"),
        scratch.path().join("clone_a2"),
    );
    clone_with_tests(&a);
    clone_with_tests(&a2);
    // A list built in clone_a2 is refused in clone_a, and the other way round.
    assert!(test_modules::validate_generated_list(&list_for(&a2), &a).is_err());
    assert!(test_modules::validate_generated_list(&list_for(&a), &a2).is_err());
    // Right root record, but one file line points into the sibling whose name starts with ours.
    let mut forged = list_for(&a);
    forged.push_str(&format!(
        "#[path = \"{}/tests/alpha_test.rs\"]\nmod stray;\n",
        fs::canonicalize(&a2).unwrap().display()
    ));
    let err =
        test_modules::validate_generated_list(&forged, &a).expect_err("sibling prefix accepted");
    assert!(err.contains("outside the building crate"), "{err}");
}

/// A checkout reached through a symlink is the same checkout (needs symlinks, so unix only).
#[cfg(unix)]
#[test]
fn a_symlinked_checkout_path_is_the_same_source_root() {
    let scratch = tempfile::tempdir().unwrap();
    let real = scratch.path().join("real_clone");
    clone_with_tests(&real);
    let link = scratch.path().join("linked_clone");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // Generated through the real path, built through the link, and the other way round.
    assert!(test_modules::validate_generated_list(&list_for(&real), &link).is_ok());
    assert!(test_modules::validate_generated_list(&list_for(&link), &real).is_ok());
}

/// When a root cannot be canonicalized, only an exact raw match is accepted.
#[test]
fn an_uncanonicalizable_root_is_refused_unless_identical() {
    let scratch = tempfile::tempdir().unwrap();
    let gone = scratch.path().join("never_created");
    let listed = format!(
        "pub const ALL_TESTS_SOURCE_ROOT: &str = {:?};\n",
        gone.display().to_string()
    );
    assert!(test_modules::validate_generated_list(&listed, &gone).is_ok());
    assert!(test_modules::validate_generated_list(&listed, &scratch.path().join("other")).is_err());
}

#[test]
fn a_list_without_a_source_root_record_is_rejected() {
    let scratch = tempfile::tempdir().unwrap();
    clone_with_tests(scratch.path());
    let old_style = list_for(scratch.path())
        .lines()
        .filter(|l| !l.starts_with("pub const"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(test_modules::validate_generated_list(&old_style, scratch.path()).is_err());
}

#[test]
fn a_listed_file_outside_the_crate_is_rejected() {
    let scratch = tempfile::tempdir().unwrap();
    let (a, b) = (
        scratch.path().join("clone_a"),
        scratch.path().join("clone_b"),
    );
    clone_with_tests(&a);
    clone_with_tests(&b);
    // Root record says A, a file line points into B: still refused.
    let mut forged = list_for(&a);
    forged.push_str(&format!(
        "#[path = \"{}/tests/alpha_test.rs\"]\nmod stray;\n",
        b.display()
    ));
    assert!(test_modules::validate_generated_list(&forged, &a).is_err());
    // The generator itself refuses a module whose file resolves outside the crate (a symlink out of tests/).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            b.join("tests/alpha_test.rs"),
            a.join("tests/escape_test.rs"),
        )
        .unwrap();
        let modules = test_modules::discover_test_modules(&a.join("tests")).unwrap();
        let err = test_modules::render_all_tests(&a, &modules)
            .expect_err("symlink out of the crate accepted");
        assert!(err.contains("outside the building crate"), "{err}");
    }
}

#[test]
fn all_rs_checks_the_recorded_root_at_compile_time() {
    let all =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/all.rs")).unwrap();
    assert!(
        all.contains("const _: () = assert!(") && !all.contains("slot2") && all.contains("fn generated_test_list_is_for_the_running_source_root"),
        "tests/all.rs must compare ALL_TESTS_SOURCE_ROOT with CARGO_MANIFEST_DIR at compile time and at run time"
    );
}
