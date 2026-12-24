//! `scripts/wj/registry_split.wj` moves a branch's entries out of the retired shared lists during the merge that retires them
//! (registry/README.md). Each test builds a small repository: a merge base with every list, a trunk that split them into
//! `registry/` files, and a branch that still edits the lists. The script must carry every entry over, leave no list behind, and
//! fail, naming the file, for anything it cannot carry.
//!
//! The tests run a copy of the script outside scripts/wj: it imports only `std`, so no packages are needed.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const ERRORS: &str = "src/diagnostics/codes_errors.rs";
const LINTS: &str = "src/diagnostics/codes_lints.rs";
const COPY: &str = "src/error_codes.rs";
const METHODS: &str = "src/stdlib_surface/known_methods.rs";

struct Repo {
    dir: tempfile::TempDir,
    script: PathBuf,
}

fn code(id: &str, title: &str) -> String {
    format!("    CodeInfo {{\n        code: \"{id}\",\n        title: \"{title}\",\n        severity: Error,\n        category: C::Type,\n        origin: O::FrontEnd,\n    }},\n")
}

fn code_file(id: &str, title: &str) -> String {
    format!("CodeInfo {{\n    code: \"{id}\",\n    title: \"{title}\",\n    severity: Severity::Error,\n    category: Category::Type,\n    origin: Origin::FrontEnd,\n}}\n")
}

fn errors(codes: &[(&str, &str)]) -> String {
    format!(
        "use C;\npub static ERRORS: &[CodeInfo] = &[\n{}];\n",
        codes.iter().map(|(c, t)| code(c, t)).collect::<String>()
    )
}

fn copies(codes: &[(&str, &str)]) -> String {
    let one = |(c, t): &(&str, &str)| {
        format!("        self.register(WjErrorCode {{\n            code: \"{c}\".to_string(),\n            title: \"{t}\".to_string(),\n        }});\n")
    };
    format!(
        "impl R {{\n    fn all(&mut self) {{\n{}    }}\n}}\n",
        codes.iter().map(one).collect::<String>()
    )
}

fn promises(max: u32, ids: &[&str]) -> String {
    format!(
        "max_pending = {max}\n{}",
        ids.iter()
            .map(|i| format!("\n[[promise]]\nid = \"{i}\"\n"))
            .collect::<String>()
    )
}

fn cases(names: &[&str]) -> String {
    format!(
        "# Cases of `wj run`.\n{}",
        names
            .iter()
            .map(|n| format!("\n[[case]]\nname = \"{n}\"\npolarity = \"positive\"\n"))
            .collect::<String>()
    )
}

fn changelog(bullets: &str) -> String {
    format!("# Changelog\n\n## [Unreleased]\n{bullets}\n## [0.1.0]\n\n### Added\n- first\n")
}

fn methods(names: &[&str]) -> String {
    format!(
        "pub const KNOWN_METHODS: &[&str] = &[\n{}];\n",
        names
            .iter()
            .map(|n| format!("    \"{n}\",\n"))
            .collect::<String>()
    )
}

impl Repo {
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join("repo").join(p)
    }

    fn write(&self, p: &str, text: &str) {
        fs::create_dir_all(self.path(p).parent().unwrap()).unwrap();
        fs::write(self.path(p), text).unwrap();
    }

    fn read(&self, p: &str) -> String {
        fs::read_to_string(self.path(p)).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    fn git(&self, args: &[&str]) -> (bool, String) {
        let o = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(self.path(""))
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr),
        )
    }

    fn commit(&self, what: &str) {
        self.git(&["add", "-A"]);
        let (ok, out) = self.git(&["commit", "-q", "-m", what]);
        assert!(ok, "{out}");
    }

    /// The script from the repository root: (exit code, output).
    fn split(&self, args: &[&str]) -> (i32, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_wj"))
            .args(["run", "--interpret", "--caps", "off"])
            .arg(&self.script)
            .args(args)
            .current_dir(self.path(""))
            .output()
            .unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr),
        )
    }

    /// `git merge` of the other side, which stops on the lists; then the script.
    fn merge_and_split(&self, other: &str) -> (i32, String) {
        let (clean, out) = self.git(&["merge", "-q", "--no-edit", "--no-commit", other]);
        assert!(
            !clean || self.git(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).0,
            "{out}"
        );
        self.split(&[])
    }
}

/// `branch` (checked out) still has the lists, `trunk` split them.
fn repo() -> Repo {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("registry_split.wj");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/wj/registry_split.wj"),
        &script,
    )
    .unwrap();
    fs::create_dir(dir.path().join("repo")).unwrap();
    let r = Repo { dir, script };
    r.git(&["init", "-q", "-b", "trunk"]);
    r.write(ERRORS, &errors(&[("WJ0001", "one"), ("WJ0002", "two")]));
    r.write(LINTS, "pub static LINTS: &[CodeInfo] = &[\n];\n");
    r.write(COPY, &copies(&[("WJ0001", "One"), ("WJ0002", "Two")]));
    r.write("docs/promises.toml", &promises(3, &["wj run", "wj build"]));
    r.write(
        "tests/promises/run.toml",
        &cases(&["run works", "run fails"]),
    );
    r.write("CHANGELOG.md", &changelog("\n### Fixed\n- a fix\n"));
    r.write(METHODS, &methods(&["len", "push"]));
    r.commit("base");
    r.git(&["branch", "branch"]);

    for f in [ERRORS, LINTS, COPY, "tests/promises/run.toml"] {
        r.git(&["rm", "-q", f]);
    }
    r.write(
        "registry/diagnostics/WJ0001.rs",
        &code_file("WJ0001", "one"),
    );
    r.write(
        "registry/diagnostics/WJ0002.rs",
        &code_file("WJ0002", "two, reworded on trunk"),
    );
    r.write("docs/promises.toml", &promises(3, &[]));
    r.write(
        "registry/promises/wj-run.toml",
        "[[promise]]\nid = \"wj run\"\n",
    );
    r.write(
        "registry/promises/wj-build.toml",
        "[[promise]]\nid = \"wj build\"\n",
    );
    r.write("tests/promises/run/README.md", "Cases of `wj run`.\n");
    r.write(
        "tests/promises/run/run-works.toml",
        "[[case]]\nname = \"run works\"\npolarity = \"positive\"\n",
    );
    r.write(
        "tests/promises/run/run-fails.toml",
        "[[case]]\nname = \"run fails\"\npolarity = \"positive\"\n",
    );
    r.write(
        "CHANGELOG.md",
        &changelog("\nOne file per entry in registry/changelog/.\n"),
    );
    r.write("registry/changelog/fixed/001-a-fix.md", "- a fix\n");
    r.write(
        METHODS,
        "pub const KNOWN_METHODS: &[&str] = include!(\"m.rs\");\n",
    );
    r.write("registry/std_methods/len", "");
    r.write("registry/std_methods/push", "");
    r.commit("split");
    r.git(&["checkout", "-q", "branch"]);
    r
}

#[test]
fn every_entry_a_branch_added_changed_or_deleted_is_carried_over() {
    let r = repo();
    r.write(
        ERRORS,
        &errors(&[
            ("WJ0001", "one, changed"),
            ("WJ0002", "two"),
            ("WJ0003", "three"),
        ]),
    );
    r.write(
        COPY,
        &copies(&[
            ("WJ0001", "One, changed"),
            ("WJ0002", "Two"),
            ("WJ0003", "Three"),
        ]),
    );
    r.write(
        "docs/promises.toml",
        &promises(3, &["wj run", "code WJ0003"]),
    );
    r.write(
        "tests/promises/run.toml",
        &cases(&["run works", "run is fast"]),
    );
    r.write("tests/promises/new.toml", &cases(&["new works"]));
    r.write(
        "CHANGELOG.md",
        &changelog("\n### Added\n- **A new** thing,\n  in two lines\n\n### Fixed\n- a fix\n"),
    );
    r.write(METHODS, &methods(&["len", "pop", "push"]));
    r.commit("the branch's entries");

    let (rc, out) = r.merge_and_split("trunk");
    assert_eq!(rc, 0, "{out}");
    assert_eq!(
        r.read("registry/diagnostics/WJ0001.rs"),
        code_file("WJ0001", "one, changed")
    );
    assert_eq!(
        r.read("registry/diagnostics/WJ0002.rs"),
        code_file("WJ0002", "two, reworded on trunk"),
        "an entry the branch left alone stays trunk's"
    );
    assert_eq!(
        r.read("registry/diagnostics/WJ0003.rs"),
        code_file("WJ0003", "three")
    );
    assert_eq!(
        r.read("registry/promises/code-wj0003.toml"),
        "[[promise]]\nid = \"code WJ0003\"\n"
    );
    assert!(
        !r.path("registry/promises/wj-build.toml").exists(),
        "a deleted entry's file goes: {out}"
    );
    assert!(
        !r.path("tests/promises/run/run-fails.toml").exists()
            && r.path("tests/promises/run/run-is-fast.toml").exists(),
        "{out}"
    );
    assert!(
        r.path("tests/promises/new/new-works.toml").exists()
            && r.path("tests/promises/new/README.md").exists(),
        "{out}"
    );
    assert_eq!(
        r.read("registry/changelog/added/a-new-thing.md"),
        "- **A new** thing,\n  in two lines\n"
    );
    assert_eq!(
        fs::read_dir(r.path("registry/changelog/fixed"))
            .unwrap()
            .count(),
        1,
        "an old bullet is not added a second time"
    );
    assert_eq!(r.read("registry/std_methods/pop"), "");
    for list in [
        ERRORS,
        LINTS,
        COPY,
        "tests/promises/run.toml",
        "tests/promises/new.toml",
    ] {
        assert!(!r.path(list).exists(), "{list} is still there: {out}");
    }
    assert_eq!(r.read("docs/promises.toml"), promises(3, &[]));
    assert_eq!(
        r.git(&["diff", "--name-only"]).1,
        "",
        "everything is staged"
    );
    let (ok, out) = r.git(&["commit", "-q", "-m", "merge"]);
    assert!(ok, "nothing is left unmerged: {out}");
    let (rc, out) = r.split(&[]);
    assert_eq!(rc, 0, "after the merge there is nothing to do: {out}");
}

#[test]
fn a_code_only_in_the_second_copy_is_left_until_it_is_dealt_with() {
    let r = repo();
    r.write(
        COPY,
        &copies(&[
            ("WJ0001", "One"),
            ("WJ0002", "Two, changed here only"),
            ("WJ0009", "Nine"),
        ]),
    );
    r.commit("copy only");
    let (rc, out) = r.merge_and_split("trunk");
    assert_eq!(rc, 1, "{out}");
    for c in ["WJ0002", "WJ0009"] {
        assert!(
            out.contains(&format!(
                "LEFT    {COPY}: {c} was added or changed only in this copy"
            )),
            "{out}"
        );
    }
    r.write(
        "registry/diagnostics/WJ0009.rs",
        &code_file("WJ0009", "nine"),
    );
    let (rc, out) = r.split(&[]);
    assert!(
        rc == 1 && !out.contains("WJ0009 was") && out.contains("WJ0002 was"),
        "{out}"
    );
    let (rc, out) = r.split(&["--keep", COPY]);
    assert_eq!(rc, 0, "{out}");
    assert!(!r.path(COPY).exists());
}

#[test]
fn an_entry_both_sides_changed_becomes_a_conflict_in_its_own_file() {
    let r = repo();
    r.write(
        ERRORS,
        &errors(&[("WJ0001", "one"), ("WJ0002", "two, reworded on the branch")]),
    );
    r.commit("reword");
    let (rc, out) = r.merge_and_split("trunk");
    let file = "registry/diagnostics/WJ0002.rs";
    assert!(
        rc == 1 && out.contains(&format!("LEFT    {file}: both sides")),
        "{out}"
    );
    let text = r.read(file);
    assert!(
        text.contains("<<<<<<<") && text.contains("on the branch") && text.contains("on trunk"),
        "{text}"
    );
    let (rc, out) = r.split(&[]);
    assert!(
        rc == 1 && out.contains("resolve the conflict markers"),
        "{out}"
    );
    r.write(file, &code_file("WJ0002", "two, reworded on both"));
    let (rc, out) = r.split(&[]);
    assert_eq!(rc, 0, "{out}");
    assert_eq!(r.read(file), code_file("WJ0002", "two, reworded on both"));
    assert!(r.git(&["commit", "-q", "-m", "merge"]).0);
}

#[test]
fn an_edit_outside_the_entries_is_left() {
    let r = repo();
    r.write(
        "docs/promises.toml",
        &promises(2, &["wj run", "wj build", "wj new"]),
    );
    r.commit("ratchet");
    let (rc, out) = r.merge_and_split("trunk");
    assert!(
        rc == 1
            && out.contains("LEFT    docs/promises.toml: it was also edited outside its entries"),
        "{out}"
    );
    assert!(
        r.path("registry/promises/wj-new.toml").exists(),
        "the entry itself is carried over: {out}"
    );
    let (rc, out) = r.split(&["--keep", "docs/promises.toml"]);
    assert!(
        rc == 1 && out.contains("LEFT    docs/promises.toml"),
        "a kept list may not hold entries: {out}"
    );
    r.write("docs/promises.toml", &promises(2, &[]));
    let (rc, out) = r.split(&["--keep", "docs/promises.toml"]);
    assert_eq!(rc, 0, "{out}");
    assert_eq!(r.read("docs/promises.toml"), promises(2, &[]));
}

#[test]
fn a_base_with_new_entries_merges_into_a_branch_that_split_the_lists() {
    let r = repo();
    r.write(
        ERRORS,
        &errors(&[("WJ0001", "one"), ("WJ0002", "two"), ("WJ0003", "three")]),
    );
    r.commit("trunk moved on");
    r.git(&["checkout", "-q", "trunk"]);
    let (rc, out) = r.merge_and_split("branch");
    assert_eq!(rc, 0, "{out}");
    assert_eq!(
        r.read("registry/diagnostics/WJ0003.rs"),
        code_file("WJ0003", "three")
    );
    assert!(!r.path(ERRORS).exists());
}

#[test]
fn outside_a_merge_a_branch_with_the_lists_fails_and_nothing_changes() {
    let r = repo();
    let (rc, out) = r.split(&[]);
    assert!(
        rc == 1
            && out.contains("git merge BASE")
            && out.contains(&format!("LEFT    {ERRORS}"))
            && out.contains("LEFT    docs/promises.toml: 2 entries"),
        "{out}"
    );
    assert_eq!(r.git(&["status", "--porcelain"]).1, "");
    let (rc, out) = r.split(&["--bogus"]);
    assert!(rc == 2 && out.contains("usage"), "{out}");
}
