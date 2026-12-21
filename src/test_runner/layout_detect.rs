//! Infer `wj test` options from project layout (`wj.toml`, `Cargo.toml`, `build/`).
//!
//! Explicit CLI flags always win; inference only fills defaults.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{DependencySpec, WjConfig};

use super::options::TestRunOptions;

/// The nearest ancestor of `start` (itself included) holding `wj.toml` / `windjammer.toml`.
fn nearest_manifest_dir(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|d| d.join("wj.toml").is_file() || d.join("windjammer.toml").is_file()).map(Path::to_path_buf)
}

/// The directory of the manifest that owns `file`: the nearest `wj.toml` / `windjammer.toml` at or above it
/// (canonical, no `\\?\` prefix), `None` when no manifest is above it or the file cannot be resolved. A test's project
/// is this directory, so a nested project's test run from an outer root is its own project's.
pub fn manifest_root_of(file: &Path) -> Option<PathBuf> {
    let abs = plain_path(file.canonicalize().ok()?);
    nearest_manifest_dir(abs.parent()?)
}

/// `canonicalize` on Windows returns the verbatim form `\\?\C:\dir`, which error messages and child processes
/// show verbatim. A drive-letter path drops the prefix; a UNC share (`\\?\UNC\host\share`) and every other path
/// stay as they are (also on Unix, where no path starts with it).
pub fn plain_path(p: PathBuf) -> PathBuf {
    let text = p.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() > 2 && rest.as_bytes()[0].is_ascii_alphabetic() && &rest[1..3] == r":\" => PathBuf::from(rest),
        _ => p,
    }
}

/// Project root for a test path: the nearest ancestor holding `wj.toml` / `windjammer.toml`.
/// Without a manifest, a test directory beside a Windjammer library entry (`src/mod.wj` or
/// `src/lib.wj`) belongs to that library, so its parent is the root; otherwise the path itself
/// (its parent for a file). Absolute and independent of the cwd.
pub fn find_project_root(test_path: &Path) -> std::io::Result<PathBuf> {
    let abs = plain_path(test_path.canonicalize()?);
    let start = if abs.is_dir() {
        abs.clone()
    } else {
        abs.parent().map(Path::to_path_buf).unwrap_or_else(|| abs.clone())
    };
    if let Some(root) = nearest_manifest_dir(&start) {
        return Ok(root);
    }
    // Only the path itself and its parent are candidates: walking further up would adopt an
    // unrelated directory (a home folder with a `src/`) as the project.
    let layout_root = [Some(start.as_path()), start.parent()]
        .into_iter()
        .flatten()
        .find(|d| {
            ["mod.wj", "lib.wj"]
                .iter()
                .any(|entry| d.join("src").join(entry).is_file())
        });
    Ok(layout_root.map(Path::to_path_buf).unwrap_or(start))
}

/// Apply dogfood-friendly defaults when the user did not set explicit flags.
pub fn apply_inferred_test_options(project_root: &Path, opts: &mut TestRunOptions) {
    infer_runtime_path_dep(project_root, opts);
    infer_dogfood_build_layout(project_root, opts);
    infer_module_file(project_root, opts);
}

fn load_wj_config(project_root: &Path) -> Option<WjConfig> {
    for name in ["wj.toml", "windjammer.toml"] {
        let path = project_root.join(name);
        if path.exists() {
            return WjConfig::load_from_file(&path).ok();
        }
    }
    None
}

/// When `wj.toml` declares `windjammer-runtime` with a path, prefer a Cargo path
/// dep over copying the runtime into the temp tree (unless `--copy-runtime`).
fn infer_runtime_path_dep(project_root: &Path, opts: &mut TestRunOptions) {
    if opts.copy_runtime {
        opts.no_runtime_copy = false;
        return;
    }
    if opts.no_runtime_copy && opts.runtime_path.is_some() {
        return;
    }

    let Some(config) = load_wj_config(project_root) else {
        return;
    };

    let runtime_path = config
        .dependencies
        .get("windjammer-runtime")
        .and_then(dependency_path)
        .map(|p| resolve_path(project_root, &p));

    if let Some(path) = runtime_path {
        if !opts.no_runtime_copy {
            opts.no_runtime_copy = true;
        }
        if opts.runtime_path.is_none() {
            opts.runtime_path = Some(path);
        }
    }
}

fn dependency_path(spec: &DependencySpec) -> Option<String> {
    match spec {
        DependencySpec::Detailed { path: Some(p), .. } => Some(p.clone()),
        _ => None,
    }
}

fn resolve_path(project_root: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    project_root
        .join(p)
        .canonicalize()
        .unwrap_or_else(|_| project_root.join(p))
}

/// Detect `[lib] path = "build/lib.rs"` (or similar) + existing outbound tree.
fn infer_dogfood_build_layout(project_root: &Path, opts: &mut TestRunOptions) {
    if opts.use_build_dir.is_some() {
        return;
    }

    let cargo = project_root.join("Cargo.toml");
    if !cargo.exists() {
        return;
    }
    let Ok(content) = fs::read_to_string(&cargo) else {
        return;
    };
    let Some(lib_path) = read_toml_lib_path(&content) else {
        return;
    };

    let build_dir = Path::new(&lib_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("build"));

    let abs_build = if build_dir.is_absolute() {
        build_dir.clone()
    } else {
        project_root.join(&build_dir)
    };

    if !abs_build.join("lib.rs").exists() {
        return;
    }
    // `src/lib.rs` is hand-written Rust (the cargo default, e.g. the compiler checkout
    // itself), never an outbound tree. Same for any directory holding Windjammer sources is the source tree, not an outbound tree.
    if build_dir == Path::new("src") || dir_has_wj_sources(&abs_build) {
        return;
    }

    opts.use_build_dir = Some(build_dir);
    if !opts.use_project_cargo {
        opts.use_project_cargo = true;
    }
}

fn dir_has_wj_sources(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten()
            .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("wj"))
    })
}

fn read_toml_lib_path(content: &str) -> Option<String> {
    let lib_start = content.find("[lib]")?;
    let section = &content[lib_start..];
    let path_key = section.find("path")?;
    let after = &section[path_key..];
    let eq = after.find('=')?;
    let rest = after[eq + 1..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        return Some(stripped[..end].to_string());
    }
    None
}

/// Enable `--module-file` when the project uses `mod.wj` multi-module layout.
///
/// Flat `src/lib.wj` is a crate root, not a module-file project. Inferring
/// `--module-file` from `lib.wj` alone caused `wj test` to build a missing
/// `src/mod.wj`, produce no library `Cargo.toml`, and skip `use crate::` rewrite.
fn infer_module_file(project_root: &Path, opts: &mut TestRunOptions) {
    if opts.module_file {
        return;
    }
    // Fresh compile path (not using prebuilt build/) benefits from module-file layout.
    if opts.use_build_dir.is_some() {
        return;
    }
    let src = project_root.join("src");
    if src.join("mod.wj").exists() {
        opts.module_file = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn infers_no_runtime_copy_from_wj_toml_path_dep() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("wj.toml"),
            r#"[package]
name = "demo"
version = "0.1.0"

[dependencies]
windjammer-runtime = { path = "../windjammer-runtime" }
"#,
        )
        .unwrap();
        let mut opts = TestRunOptions::default();
        apply_inferred_test_options(root, &mut opts);
        assert!(opts.no_runtime_copy);
        assert!(opts.runtime_path.is_some());
    }

    #[test]
    fn copy_runtime_overrides_inference() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("wj.toml"),
            r#"[package]
name = "demo"
version = "0.1.0"

[dependencies]
windjammer-runtime = { path = "../windjammer-runtime" }
"#,
        )
        .unwrap();
        let mut opts = TestRunOptions {
            copy_runtime: true,
            ..TestRunOptions::default()
        };
        apply_inferred_test_options(root, &mut opts);
        assert!(!opts.no_runtime_copy);
    }

    #[test]
    fn infers_use_build_dir_from_cargo_lib_path() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("build")).unwrap();
        fs::write(root.join("build/lib.rs"), "// stub\n").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            r#"[package]
name = "demo"
version = "0.1.0"
edition = "2021"

[lib]
name = "demo"
path = "build/lib.rs"
"#,
        )
        .unwrap();
        let mut opts = TestRunOptions::default();
        apply_inferred_test_options(root, &mut opts);
        assert_eq!(opts.use_build_dir.as_deref(), Some(Path::new("build")));
        assert!(opts.use_project_cargo);
    }

    #[test]
    fn plain_path_drops_the_verbatim_prefix_of_a_drive_path_only() {
        assert_eq!(plain_path(PathBuf::from(r"\\?\C:\work\proj")), PathBuf::from(r"C:\work\proj"));
        assert_eq!(plain_path(PathBuf::from(r"\\?\UNC\host\share\proj")), PathBuf::from(r"\\?\UNC\host\share\proj"));
        assert_eq!(plain_path(PathBuf::from("/usr/lib")), PathBuf::from("/usr/lib"));
        assert_eq!(plain_path(PathBuf::from(r"C:\work")), PathBuf::from(r"C:\work"));
    }

    #[test]
    fn a_nested_project_owns_its_tests_even_when_found_from_the_outer_root() {
        let tmp = TempDir::new().unwrap();
        let root = plain_path(tmp.path().canonicalize().unwrap());
        fs::create_dir_all(root.join("sub/tests")).unwrap();
        fs::write(root.join("wj.toml"), "[package]\nname = \"outer\"\n").unwrap();
        fs::write(root.join("sub/wj.toml"), "[package]\nname = \"sub\"\n").unwrap();
        fs::write(root.join("sub/tests/b_test.wj"), "").unwrap();
        assert_eq!(manifest_root_of(&root.join("sub/tests/b_test.wj")), Some(root.join("sub")));
        assert_eq!(find_project_root(&root).unwrap(), root);
        fs::create_dir_all(root.join("loose")).unwrap();
        assert_eq!(manifest_root_of(&root.join("loose/missing_test.wj")), None);
    }

    #[test]
    fn project_root_comes_from_the_test_path_not_the_cwd() {
        let tmp = TempDir::new().unwrap();
        let root = plain_path(tmp.path().canonicalize().unwrap());
        fs::create_dir_all(root.join("proj/src")).unwrap();
        fs::write(root.join("proj/wj.toml"), "[package]\nname = \"p\"\n").unwrap();
        assert_eq!(find_project_root(&root.join("proj/src")).unwrap(), root.join("proj"));
        fs::create_dir_all(root.join("loose/tests")).unwrap();
        assert_eq!(find_project_root(&root.join("loose/tests")).unwrap(), root.join("loose/tests"));
    }

    #[test]
    fn tests_beside_a_windjammer_src_without_a_manifest_use_the_parent_as_root() {
        let tmp = TempDir::new().unwrap();
        let root = plain_path(tmp.path().canonicalize().unwrap());
        fs::create_dir_all(root.join("lib/src")).unwrap();
        fs::create_dir_all(root.join("lib/tests")).unwrap();
        fs::write(root.join("lib/src/mod.wj"), "pub mod domain\n").unwrap();
        fs::write(root.join("lib/tests/a_test.wj"), "").unwrap();
        assert_eq!(find_project_root(&root.join("lib/tests")).unwrap(), root.join("lib"));
        assert_eq!(find_project_root(&root.join("lib/tests/a_test.wj")).unwrap(), root.join("lib"));
        // A Rust crate's `src/` (even one carrying a stray `.wj`) does not claim the tests.
        fs::create_dir_all(root.join("rs/src/prelude")).unwrap();
        fs::create_dir_all(root.join("rs/tests")).unwrap();
        fs::write(root.join("rs/src/lib.rs"), "").unwrap();
        fs::write(root.join("rs/src/prelude/arena.wj"), "").unwrap();
        assert_eq!(find_project_root(&root.join("rs/tests")).unwrap(), root.join("rs/tests"));
        // Two levels up is never adopted.
        fs::create_dir_all(root.join("lib/tests/deep")).unwrap();
        assert_eq!(find_project_root(&root.join("lib/tests/deep")).unwrap(), root.join("lib/tests/deep"));
    }

    #[test]
    fn hand_written_src_lib_rs_is_not_a_prebuilt_tree() {
        // Regression: `wj test` inside the compiler checkout treated `src/lib.rs`
        // ([lib] path = "src/lib.rs") as a pre-built library and cargo failed with
        // "single file packages cannot be used as dependencies".
        for (lib_dir, extra) in [("src", None), ("gen", Some("gen/a.wj"))] {
            let tmp = TempDir::new().unwrap();
            let root = tmp.path();
            fs::create_dir_all(root.join(lib_dir)).unwrap();
            fs::write(root.join(lib_dir).join("lib.rs"), "// rust\n").unwrap();
            if let Some(x) = extra {
                fs::write(root.join(x), "fn main() {}\n").unwrap();
            }
            fs::write(
                root.join("Cargo.toml"),
                format!("[package]\nname = \"x\"\nversion = \"0.1.0\"\n[lib]\npath = \"{lib_dir}/lib.rs\"\n"),
            )
            .unwrap();
            let mut opts = TestRunOptions::default();
            apply_inferred_test_options(root, &mut opts);
            assert!(
                opts.use_build_dir.is_none(),
                "{lib_dir} inferred as build dir"
            );
            assert!(!opts.use_project_cargo);
        }
    }

    #[test]
    fn flat_lib_wj_does_not_infer_module_file() {
        // Idiomatic single-file packages use src/lib.wj (crate root), not mod.wj.
        // Inferring --module-file made wj test build a missing src/mod.wj and skip
        // the library Cargo.toml / use-crate rewrite (ecosystem wj-dotenv).
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.wj"), "pub fn parse() {}\n").unwrap();
        let mut opts = TestRunOptions::default();
        apply_inferred_test_options(root, &mut opts);
        assert!(
            !opts.module_file,
            "flat src/lib.wj must not enable --module-file"
        );
    }

    #[test]
    fn mod_wj_infers_module_file() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/mod.wj"), "pub mod domain\n").unwrap();
        let mut opts = TestRunOptions::default();
        apply_inferred_test_options(root, &mut opts);
        assert!(opts.module_file);
    }
}
