//! Two modules may each declare a struct, an enum or a trait of one name (`inventory::item::Item` and
//! `shop::item::Item`, `audio::port::Port` and `ports::port::Port`): every written name means the declaration its
//! module sees, through `use`, `as` and qualified paths. Both interpreter engines and the compiled build must print the
//! recorded output of each fixture in `tests/fixtures/same_name_types/`.
//! `wj check` judges each impl against the trait declaration its scope names, never a merge of same-named traits.

use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn fixture(case: &str) -> (tempfile::TempDir, PathBuf) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/same_name_types").join(case);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(case);
    copy_dir(&src, &dir);
    (tmp, dir)
}

fn interpreted(dir: &Path, engine: &str) -> String {
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--engine", engine])
        .arg(dir.join("src/main.wj"))
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "interpreter ({engine}) failed:\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn compiled(dir: &Path) -> String {
    let out = dir.join("out");
    let build = Command::new(WJ).args(["build", "--release"]).arg(dir.join("src/main.wj")).arg("-o").arg(&out).current_dir(dir).output().unwrap();
    let log = String::from_utf8_lossy(&build.stderr).to_string() + &String::from_utf8_lossy(&build.stdout);
    assert!(build.status.success(), "compiled build failed:\n{log}");
    let bin = out.join("target/release/repro");
    let run = Command::new(&bin).output().unwrap_or_else(|e| panic!("run {}: {e}", bin.display()));
    assert!(run.status.success(), "compiled program failed:\n{}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8_lossy(&run.stdout).to_string()
}

/// The walker, the resolved engine and the compiled program each print `want`.
fn check(case: &str, want: &str) {
    let (_tmp, dir) = fixture(case);
    assert_eq!(interpreted(&dir, "walker"), want, "walker");
    assert_eq!(interpreted(&dir, "resolved"), want, "resolved engine");
    assert_eq!(compiled(&dir), want, "compiled");
}

/// Two `Item` structs with different fields and methods: constructors, literals, a renamed import and a qualified path.
#[test]
fn two_structs_of_one_name_keep_their_fields_and_methods() {
    check("structs", "3x rope\nlamp @ 250\noil @ 40\n225 true false 20\n16\n");
}

/// Two `Status` enums with different variants: construction, `match` and `if let` on each, through a renamed import.
#[test]
fn two_enums_of_one_name_keep_their_variants_in_match() {
    check("enums", "idle 0\nbusy 3 3\nfailed 7 timeout 7\ndone build 5\npending -1\nlate ship\n18\n");
}

/// Two `Port` traits with different required methods and same-named defaults, each implemented by its own type, used as
/// generic bounds (one imported, one by its qualified path) and called as `Trait::method(x)` through an imported and a
/// renamed name; and one `Describe` trait implemented for both `Item` structs, one of which overrides its default.
#[test]
fn two_traits_of_one_name_and_one_trait_for_two_same_named_types() {
    check("traits", "3x rope | lamp @ 250\n3x rope! | SALE lamp\n8 audio played 8\nport opened 20\n20 8\n");
}

/// One trait implemented through a renamed import (`use crate::a::Show as S`, `impl S for P`) in a program that
/// declares no name twice: the impl still gets the trait's default method, called as `p.twice()` and as `S::twice(q)`.
#[test]
fn renamed_trait_import_keeps_its_default_methods() {
    check("renamed_trait", "6 8\n");
}

/// `wj check` on a copy of fixture `case`, after `edit` (when given) replaces one text in file `file` of it: the
/// combined output and whether the check succeeded.
fn checked(case: &str, edit: Option<(&str, &str, &str)>) -> (String, bool) {
    let (_tmp, dir) = fixture(case);
    if let Some((file, from, to)) = edit {
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches(from).count(), 1, "{file} must contain the edited text once");
        std::fs::write(&path, text.replace(from, to)).unwrap();
    }
    let o = Command::new(WJ).arg("check").arg(dir.join("src/main.wj")).current_dir(&dir).stdin(std::process::Stdio::null()).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr), o.status.success())
}

const SOCKET_OPEN: &str = "    fn open(self) -> bool {\n        self.opens += 1\n        true\n    }\n\n";

/// `wj check` judges each impl against the trait its scope names: `impl Port for Socket` in `ports::port` must define
/// `ports::port::Port`'s `open`, which `audio::port::Port` does not declare. Two traits of one name are never merged.
#[test]
fn check_reports_a_missing_item_of_the_same_named_trait_the_impl_names() {
    let (out, ok) = checked("traits", Some(("src/ports/port.wj", SOCKET_OPEN, "")));
    assert!(!ok && out.contains("WJ0018") && out.contains("missing: `open`"), "want WJ0018 missing: `open`:\n{out}");
}

/// The unedited fixture implements both `Port` traits completely: no WJ0018 for either one.
#[test]
fn check_accepts_complete_impls_of_two_same_named_traits() {
    let (out, ok) = checked("traits", None);
    assert!(ok && !out.contains("WJ0018"), "want no WJ0018:\n{out}");
}

/// `impl S for P` with `use crate::a::Show as S`: the check resolves the renamed import to `Show` and reports its
/// missing required method.
#[test]
fn check_reports_a_missing_item_of_a_trait_implemented_through_a_renamed_import() {
    let (out, ok) = checked("renamed_trait", Some(("src/main.wj", "    fn show(self) -> int {\n        self.x\n    }\n", "")));
    assert!(!ok && out.contains("WJ0018") && out.contains("missing: `show`"), "want WJ0018 missing: `show`:\n{out}");
}
