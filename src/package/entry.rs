//! What a build or run is for: the one rule that decides whether the project's `[dev-dependencies]` exist.
//!
//! A test entry (`wj test`, interpreted and compiled) sees the project's `[dev-dependencies]` as it sees its
//! `[dependencies]`. A run or build entry (`wj run`, `wj build`, the REPL's program) does not: for it a dev-dependency
//! does not exist, and a call into one is an error naming the crate as a dev-dependency (ADR-0031, "Test-only surfaces").
//! Inside one project the same rule holds per source file: test sources (`test_module_gate::is_test_source_path`)
//! are test entries, every other source is a run entry, so a library or program file never calls a dev-dependency
//! even while `wj test` loads it. Every consumer asks [`Entry::sees_dev_dependencies`]; nothing else decides it.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entry {
    /// `wj run`, `wj build`, `wj repl`: the program as it ships.
    Run,
    /// `wj test`: the program plus its tests.
    Test,
}

impl Entry {
    /// Do the project's `[dev-dependencies]` exist for this entry?
    pub fn sees_dev_dependencies(self) -> bool {
        self == Entry::Test
    }

    /// The entry a source file of the project at `project_root` is: a test source is [`Entry::Test`], every other file
    /// [`Entry::Run`]. Judged on the path inside the project, so a project that itself sits under a `tests/` directory
    /// (a fixture) is not all tests.
    pub fn of_source(project_root: &Path, file: &Path) -> Entry {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let inside = file.strip_prefix(project_root).map(Path::to_path_buf).or_else(|_| canon(file).strip_prefix(canon(project_root)).map(Path::to_path_buf));
        if crate::test_module_gate::is_test_source_path(inside.as_deref().unwrap_or(file)) {
            Entry::Test
        } else {
            Entry::Run
        }
    }

    /// Short name, part of cache keys and messages (`run`, `test`).
    pub fn name(self) -> &'static str {
        match self {
            Entry::Run => "run",
            Entry::Test => "test",
        }
    }
}

/// Crate names (path spelling, `-` written `_`) the project at `manifest_dir` declares only under
/// `[dev-dependencies]`, sorted. A crate under both tables is a dependency. No manifest, or one that does not
/// parse: empty (the manifest's own errors are reported elsewhere).
pub fn dev_only_names(manifest_dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(manifest_dir.join("wj.toml")) else { return Vec::new() };
    let Ok(doc) = text.parse::<toml::Value>() else { return Vec::new() };
    let keys = |table: &str| -> Vec<String> {
        doc.get(table).and_then(|d| d.as_table()).map(|t| t.keys().map(|k| k.replace('-', "_")).collect()).unwrap_or_default()
    };
    let deps = keys("dependencies");
    let mut dev: Vec<String> = keys("dev-dependencies").into_iter().filter(|n| !deps.contains(n)).collect();
    dev.sort();
    dev.dedup();
    dev
}

/// The error text for a call into the dev-dependency `krate` from code whose entry does not see it. One wording
/// for the checker (`WJ0224`) and the interpreter's loader.
pub fn dev_dependency_message(krate: &str, manifest: &Path) -> String {
    format!(
        "`{krate}` is a dev-dependency: {} declares it under [dev-dependencies], so only tests (`wj test`, test sources such as `tests/*.wj` and `*_test.wj`) can call it; `wj run` and `wj build` never load it",
        manifest.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_test_entry_sees_dev_dependencies() {
        assert!(Entry::Test.sees_dev_dependencies());
        assert!(!Entry::Run.sees_dev_dependencies());
        let root = Path::new("/w/tests/app");
        assert_eq!(Entry::of_source(root, &root.join("tests/fake_test.wj")), Entry::Test);
        assert_eq!(Entry::of_source(root, &root.join("src/gpu_test.wj")), Entry::Test);
        // the project's own directory under `tests/` does not make its program a test
        assert_eq!(Entry::of_source(root, &root.join("src/main.wj")), Entry::Run);
    }

    #[test]
    fn dev_only_names_leave_out_crates_that_are_also_dependencies() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join("wj.toml"),
            "[package]\nname = \"app\"\n\n[dependencies]\nprobe = { path = \"../probe\" }\n\n[dev-dependencies]\nprobe-testing = { path = \"../pt\" }\nprobe = { path = \"../probe\" }\n",
        )
        .unwrap();
        assert_eq!(dev_only_names(tmp.path()), ["probe_testing"]);
        assert!(dev_only_names(&tmp.path().join("nowhere")).is_empty());
    }
}
