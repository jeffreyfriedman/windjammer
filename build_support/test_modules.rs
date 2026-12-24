//! Test-module discovery for the consolidated `tests/all.rs` binary.
//!
//! Shared by `build.rs` (which generates the module list) and
//! `tests/build_test_module_discovery_test.rs` (which checks the rule), via `#[path]`.
//!
//! Rule:
//!   * every top-level `tests/*.rs` except `all.rs` is a module named after its file stem;
//!   * every `.rs` file in a sub-directory that contains a `#[test]` is a module named after its
//!     path (`sub/dir/file.rs` -> `sub__dir__file`);
//!   * `common/` and `fixtures/` (shared helpers and data), hidden directories and
//!     `*.expected.rs` snapshot data are never modules;
//!   * two files that map to the same module name are an error, never a silent overwrite.

use std::fs;
use std::path::{Path, PathBuf};

/// The generated entry point itself; never a module.
pub const TEST_BINARY_ENTRY: &str = "all";
/// Directories holding helpers/data, not tests.
pub const NON_TEST_DIRS: [&str; 2] = ["common", "fixtures"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestModule {
    /// Rust module name inside the generated list.
    pub name: String,
    /// Path relative to the tests directory, `/`-separated.
    pub rel_path: String,
}

pub fn discover_test_modules(tests_dir: &Path) -> Result<Vec<TestModule>, String> {
    let mut modules = Vec::new();
    walk(tests_dir, "", &mut modules)?;
    modules.sort_by(|a, b| a.name.cmp(&b.name).then(a.rel_path.cmp(&b.rel_path)));
    for pair in modules.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(format!(
                "test module name `{}` is produced by both `{}` and `{}`; rename one of them",
                pair[0].name, pair[0].rel_path, pair[1].rel_path
            ));
        }
    }
    Ok(modules)
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<TestModule>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();
        let rel_path = if rel.is_empty() {
            file_name.clone()
        } else {
            format!("{rel}/{file_name}")
        };
        if path.is_dir() {
            if file_name.starts_with('.') || NON_TEST_DIRS.contains(&file_name.as_str()) {
                continue;
            }
            walk(&path, &rel_path, out)?;
        } else if let Some(module) = module_for_file(&path, &rel_path, rel.is_empty()) {
            out.push(module);
        }
    }
    Ok(())
}

fn module_for_file(path: &Path, rel_path: &str, top_level: bool) -> Option<TestModule> {
    let stem = rel_path.strip_suffix(".rs")?;
    if rel_path.ends_with(".expected.rs") {
        return None;
    }
    if top_level {
        if stem == TEST_BINARY_ENTRY {
            return None;
        }
        return Some(TestModule {
            name: stem.to_string(),
            rel_path: rel_path.to_string(),
        });
    }
    let source = fs::read_to_string(path).ok()?;
    if !source.contains("#[test]") {
        return None; // helper module pulled in explicitly via #[path]
    }
    let name: String = stem
        .split('/')
        .collect::<Vec<_>>()
        .join("__")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(TestModule {
        name,
        rel_path: rel_path.to_string(),
    })
}

/// Name of the constant `tests/all.rs` compares with `CARGO_MANIFEST_DIR` at compile time.
pub const SOURCE_ROOT_CONST: &str = "ALL_TESTS_SOURCE_ROOT";

/// `abs` with the Windows `\\?\` prefix removed and forward slashes only (the form `#[path]` needs).
fn attr_form(abs: &Path) -> String {
    let mut s = abs.display().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    s.replace('\\', "/")
}

/// Canonical form of `p`, or `p` itself when it does not exist.
fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The generated `$OUT_DIR/all_tests_generated.rs`. Absolute `#[path]`s are required (a relative one resolves from
/// OUT_DIR), so the list is only valid for the source root that wrote it. It therefore records that root in
/// `ALL_TESTS_SOURCE_ROOT`, which `tests/all.rs` checks against `CARGO_MANIFEST_DIR` at compile time: cargo reuses a
/// build script's output when a shared target dir is built from another clone (it keys the package by its
/// workspace-relative path), and without the check that clone would silently compile the OTHER clone's tests.
/// A listed file outside `manifest_dir` is an error, never emitted.
pub fn render_all_tests(manifest_dir: &Path, modules: &[TestModule]) -> Result<String, String> {
    let root = canon(manifest_dir);
    let tests_dir = canon(&manifest_dir.join("tests"));
    let mut entries = vec![("test_utils".to_string(), "common/test_utils.rs".to_string())];
    entries.extend(modules.iter().map(|m| (m.name.clone(), m.rel_path.clone())));
    let mut out = String::new();
    out.push_str("// AUTO-GENERATED by build.rs; do not edit.\n");
    out.push_str("// Consolidates all *_test.rs / *_tests.rs files into one binary\n");
    out.push_str("// to avoid ~800 separate link operations.\n\n");
    out.push_str("// Absolute paths with forward slashes: relative paths resolve from OUT_DIR\n");
    out.push_str(
        "// (not tests/), and Windows canonicalize() adds \\\\?\\ which breaks escapes.\n",
    );
    out.push_str(
        "// The list is valid for ONE source root, recorded below and checked by tests/all.rs.\n\n",
    );
    // Raw, as cargo hands it to both build.rs and rustc (`env!("CARGO_MANIFEST_DIR")`), so the compile-time compare is exact.
    out.push_str(&format!(
        "pub const {SOURCE_ROOT_CONST}: &str = {:?};\n\n",
        manifest_dir.display().to_string()
    ));
    for (name, rel) in &entries {
        let file = canon(&tests_dir.join(rel));
        if !file.starts_with(&root) {
            return Err(format!(
                "test file `{}` (module `{name}`) is outside the building crate `{}`",
                file.display(),
                root.display()
            ));
        }
        out.push_str(&format!(
            "#[path = \"{}\"]\nmod {name};\n\n",
            attr_form(&file)
        ));
    }
    Ok(out)
}

/// Undo the `{:?}` quoting `render_all_tests` applies to the recorded root.
fn unquote(v: &str) -> String {
    let inner = v.trim().trim_start_matches('"').trim_end_matches('"');
    inner.replace("\\\\", "\\").replace("\\\"", "\"")
}

/// Same checkout? Compares canonical paths (a symlinked checkout path, drive-letter case on Windows); when either side
/// cannot be canonicalized it falls back to the raw paths and accepts only an exact match, never on error.
fn same_root(recorded: &Path, current: &Path) -> bool {
    match (fs::canonicalize(recorded), fs::canonicalize(current)) {
        (Ok(a), Ok(b)) => a == b,
        _ => recorded == current,
    }
}

/// Check a generated list against the source root now being built. Err names the problem: the list was written for
/// another root (stale shared-target output), has no root record, or lists a file outside `manifest_dir`.
pub fn validate_generated_list(content: &str, manifest_dir: &Path) -> Result<(), String> {
    let want = attr_form(&canon(manifest_dir));
    let recorded = content
        .lines()
        .find_map(|l| l.strip_prefix(&format!("pub const {SOURCE_ROOT_CONST}: &str = ")))
        .map(|v| unquote(v.trim_end_matches(';')));
    match recorded {
        None => return Err("generated test list has no source-root record (written by an older build script)".into()),
        Some(r) if !same_root(Path::new(&r), manifest_dir) => {
            return Err(format!(
                "generated test list was written for another source root `{r}`, this build is `{}`: stale build-script output in a shared target dir",
                manifest_dir.display()
            ))
        }
        Some(_) => {}
    }
    for line in content.lines() {
        if let Some(path) = line
            .strip_prefix("#[path = \"")
            .and_then(|l| l.strip_suffix("\"]"))
        {
            // Whole path components: `clone_a2/x` is not inside `clone_a`.
            if !Path::new(path).starts_with(Path::new(&want)) {
                return Err(format!(
                    "generated test list names `{path}`, outside the building crate `{want}`"
                ));
            }
        }
    }
    Ok(())
}
