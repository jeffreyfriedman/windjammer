//! `go run`-style project discovery for `wj run` / `wj test`, shared by the interpreted and compiled paths.
//!
//! - no path: find `wj.toml` upward from the working directory, run its default binary;
//! - a directory: its `main.wj`, `src/main.wj`, or the project's default binary;
//! - a file: that file;
//! - `--bin NAME`: a `[[bin]]` entry of `wj.toml`, `src/bin/NAME.wj`, or `cmd/NAME/main.wj`.
//!
//! The result names the entry file and the source root its modules live in; module layout inside the
//! source root is [`super::sources::program_sources`].

use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "wj.toml";
/// The package layout's source directory (`<package>/src`), beside the manifest.
pub const PACKAGE_SOURCE_DIR: &str = "src";

/// One runnable binary of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinTarget {
    pub name: String,
    pub entry: PathBuf,
}

/// What `wj run` executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTarget {
    /// Directory holding `wj.toml` (None for a loose script or directory without a manifest).
    pub project_root: Option<PathBuf>,
    pub entry: PathBuf,
    /// Root of the entry's module tree (`src/`, the entry's own directory for `cmd/x/main.wj`, ...).
    pub source_root: PathBuf,
}

/// Nearest ancestor directory (including `start`) containing `wj.toml`.
pub fn find_manifest_dir(start: &Path) -> Option<PathBuf> {
    let start = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    let mut dir: &Path = if start.is_file() { start.parent()? } else { &start };
    loop {
        if dir.join(MANIFEST).is_file() {
            return Some(dir.to_path_buf());
        }
        dir = dir.parent()?;
    }
}

/// Crate names (`-` spelled `_`) of the `[dependencies]` and `[dev-dependencies]` the project at `root` declares.
pub fn dependency_crate_names(root: &Path) -> std::collections::HashSet<String> {
    let Some(v) = std::fs::read_to_string(root.join(MANIFEST)).ok().and_then(|t| t.parse::<toml::Value>().ok()) else {
        return Default::default();
    };
    ["dependencies", "dev-dependencies"]
        .iter()
        .filter_map(|table| v.get(*table).and_then(|t| t.as_table()))
        .flat_map(|t| t.keys().map(|k| k.replace('-', "_")))
        .collect()
}

/// Every crate name a path in the package at `root` can start with from outside it, as its manifest declares them: the
/// dependency crates ([`dependency_crate_names`]) and the package's own library name ([`own_lib_name`]).
pub fn declared_crate_names(root: &Path) -> std::collections::HashSet<String> {
    let mut names = dependency_crate_names(root);
    names.extend(own_lib_name(root));
    names
}

/// The name the package's library is imported by (`use app::money` in its tests): `[lib] name`, else the package
/// name, `-` spelled `_` (Cargo's rule, which the compiled test crate follows).
pub fn own_lib_name(root: &Path) -> Option<String> {
    let v: toml::Value = std::fs::read_to_string(root.join(MANIFEST)).ok()?.parse().ok()?;
    let lib = v.get("lib").and_then(|l| l.get("name")).and_then(|n| n.as_str()).filter(|n| !n.is_empty());
    let name = lib.map(str::to_string).or_else(|| package_name(root))?;
    Some(name.replace('-', "_"))
}

fn package_name(root: &Path) -> Option<String> {
    let v: toml::Value = std::fs::read_to_string(root.join(MANIFEST)).ok()?.parse().ok()?;
    let name = v.get("package")?.get("name")?.as_str()?.to_string();
    (!name.is_empty()).then_some(name)
}

/// Binaries of the project at `root`, in priority order (the first is the default):
/// `[[bin]]` entries, `src/main.wj` (named after the package), `main.wj`, `cmd/*/main.wj`, `src/bin/*.wj`.
pub fn bin_targets(root: &Path) -> Vec<BinTarget> {
    let mut out: Vec<BinTarget> = Vec::new();
    let mut push = |name: String, entry: PathBuf| {
        if entry.is_file() && !out.iter().any(|b| b.name == name || b.entry == entry) {
            out.push(BinTarget { name, entry });
        }
    };
    let manifest: Option<toml::Value> =
        std::fs::read_to_string(root.join(MANIFEST)).ok().and_then(|s| s.parse().ok());
    if let Some(bins) = manifest.as_ref().and_then(|m| m.get("bin")).and_then(|b| b.as_array()) {
        for b in bins {
            if let (Some(n), Some(p)) = (b.get("name").and_then(|v| v.as_str()), b.get("path").and_then(|v| v.as_str())) {
                push(n.to_string(), root.join(p));
            }
        }
    }
    let pkg = package_name(root).unwrap_or_else(|| {
        root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "main".into())
    });
    push(pkg.clone(), root.join("src").join("main.wj"));
    push(pkg, root.join("main.wj"));
    for (dir, nested) in [(root.join("cmd"), true), (root.join("src").join("bin"), false)] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if nested && p.is_dir() {
                push(name, p.join("main.wj"));
            } else if !nested && p.extension().is_some_and(|e| e == "wj") {
                push(name, p);
            }
        }
    }
    out
}

/// Source root for an entry file: its own directory for a binary that owns a directory
/// (`cmd/x/main.wj`, `src/bin/x/main.wj`) or a loose script, `src/` for `src/main.wj` and `src/bin/*.wj`.
pub fn source_root_for(entry: &Path, project_root: Option<&Path>) -> PathBuf {
    let parent = entry.parent().map(Path::to_path_buf).unwrap_or_default();
    if let Some(root) = project_root {
        let src = root.join("src");
        let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let pc = canon(&parent);
        if pc == canon(&src.join("bin")) {
            return src;
        }
        if pc == canon(&src) || pc == canon(root) {
            return parent;
        }
        // any other directory (cmd/x/, tools/y/): the binary's own directory is its crate
        return parent;
    }
    crate::project_paths::find_source_root(entry)
        .map(Path::to_path_buf)
        .unwrap_or(parent)
}

/// Whether `entry` is the crate root of its own module tree: a `main.wj` / `lib.wj`, or a binary the project
/// declares (`bin_targets`). Any other file given to `wj run` / `wj build` is a script.
pub fn is_crate_root_entry(entry: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    entry.file_name().is_some_and(|n| n == "main.wj" || n == "lib.wj")
        || find_manifest_dir(entry).is_some_and(|r| bin_targets(&r).iter().any(|b| canon(&b.entry) == canon(entry)))
}

/// The directories a script's `use crate::name` / `mod name` modules are looked up in, in order: the script's own
/// directory, then the package it belongs to (the directory of the nearest `wj.toml` above it) and that package's
/// source directory. A script does not own its directory, so a runner or a tool kept anywhere in a package imports
/// the package's modules; where the script lives or what its folder is called never changes the result.
/// The one rule for interpreted runs (`interpreter::project::script_sources`) and compiled builds
/// (`compiler::lone_script_modules`).
pub fn script_module_roots(entry: &Path) -> Vec<PathBuf> {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let mut roots = vec![entry_dir(entry)];
    if let Some(package) = find_manifest_dir(entry) {
        for r in [package.clone(), package.join(PACKAGE_SOURCE_DIR)] {
            if !roots.iter().any(|x| canon(x) == canon(&r)) {
                roots.push(r);
            }
        }
    }
    roots
}

/// The directories the modules of the build or run whose entry is `entry` are looked up in: a crate root owns its
/// directory; a script also reaches its package ([`script_module_roots`]).
pub fn entry_module_roots(entry: &Path) -> Vec<PathBuf> {
    if is_crate_root_entry(entry) {
        return vec![entry_dir(entry)];
    }
    script_module_roots(entry)
}

/// The directory holding the file `entry` (`.` for a bare file name, whose `parent()` is the empty path).
fn entry_dir(entry: &Path) -> PathBuf {
    match entry.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// The file of the top-level module `name` in `root`: `name.wj` or `name/mod.wj`.
pub fn module_file_in(root: &Path, name: &str) -> Option<PathBuf> {
    [root.join(format!("{name}.wj")), root.join(name).join("mod.wj")].into_iter().find(|p| p.is_file())
}

/// Resolve what `wj run [PATH] [--bin NAME]` should execute.
pub fn resolve_run_target(path: Option<&Path>, cwd: &Path, bin: Option<&str>) -> Result<RunTarget, String> {
    let start = path.map(|p| if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) });
    if let Some(p) = &start {
        if !p.exists() {
            return Err(format!("no such file or directory: {}", path.unwrap().display()));
        }
        if p.is_file() && bin.is_none() {
            let project_root = find_manifest_dir(p);
            return Ok(RunTarget {
                source_root: source_root_for(p, project_root.as_deref()),
                project_root,
                entry: p.clone(),
            });
        }
        if p.is_dir() && bin.is_none() {
            for cand in ["main.wj", "src/main.wj"] {
                let e = p.join(cand);
                if e.is_file() {
                    let project_root = find_manifest_dir(&e);
                    return Ok(RunTarget {
                        source_root: source_root_for(&e, project_root.as_deref()),
                        project_root,
                        entry: e,
                    });
                }
            }
        }
    }
    let from = start.unwrap_or_else(|| cwd.to_path_buf());
    let root = find_manifest_dir(&from).ok_or_else(|| {
        format!(
            "could not find `{}` in {} or any parent directory (pass a .wj file or a directory with main.wj)\nhelp: run `wj new <name>` to create a project, add a `{}` containing `[package]` and `name = \"<name>\"` to this directory, or run a single file with `wj run path/to/main.wj`",
            MANIFEST,
            from.display(),
            MANIFEST
        )
    })?;
    let bins = bin_targets(&root);
    let chosen = match bin {
        Some(name) => bins.iter().find(|b| b.name == name).cloned().ok_or_else(|| {
            format!("no binary named `{}`; available: {}", name, names(&bins))
        })?,
        None => bins
            .first()
            .cloned()
            .ok_or_else(|| format!("no binary in {} (expected src/main.wj, main.wj, [[bin]], cmd/*/main.wj or src/bin/*.wj)", root.display()))?,
    };
    Ok(RunTarget {
        source_root: source_root_for(&chosen.entry, Some(&root)),
        entry: chosen.entry,
        project_root: Some(root),
    })
}

fn names(bins: &[BinTarget]) -> String {
    if bins.is_empty() {
        return "none".into();
    }
    bins.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, s: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn missing_manifest_names_the_file_and_says_what_to_create() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().canonicalize().unwrap();
        let e = resolve_run_target(None, &r, None).unwrap_err();
        assert!(e.contains("could not find `wj.toml` in"), "{e}");
        let help = e.lines().find_map(|l| l.strip_prefix("help: ")).expect("a help line");
        assert!(help.contains("wj new") && help.contains("`wj.toml`") && help.contains("wj run path/to/main.wj"), "{e}");
    }

    #[test]
    fn finds_manifest_upward_and_default_binary() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().canonicalize().unwrap();
        write(&r, "wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n");
        write(&r, "src/main.wj", "fn main() {}\n");
        write(&r, "src/deep/x.wj", "");
        write(&r, "cmd/tool/main.wj", "fn main() {}\n");
        write(&r, "src/bin/aux.wj", "fn main() {}\n");
        let t = resolve_run_target(None, &r.join("src/deep"), None).unwrap();
        assert_eq!(t.entry, r.join("src/main.wj"));
        assert_eq!(t.source_root, r.join("src"));
        let names: Vec<String> = bin_targets(&r).into_iter().map(|b| b.name).collect();
        assert_eq!(names, vec!["app", "tool", "aux"]);
        let tool = resolve_run_target(None, &r, Some("tool")).unwrap();
        assert_eq!(tool.source_root, r.join("cmd/tool"));
        let aux = resolve_run_target(None, &r, Some("aux")).unwrap();
        assert_eq!(aux.source_root, r.join("src"));
        let by_dir = resolve_run_target(Some(Path::new("cmd/tool")), &r, None).unwrap();
        assert_eq!(by_dir.entry, r.join("cmd/tool/main.wj"));
        assert!(resolve_run_target(None, &r, Some("nope")).unwrap_err().contains("available: app, tool, aux"));
    }

    #[test]
    fn manifest_bins_come_first() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().canonicalize().unwrap();
        write(&r, "wj.toml", "[package]\nname = \"app\"\n\n[[bin]]\nname = \"srv\"\npath = \"server/main.wj\"\n");
        write(&r, "server/main.wj", "fn main() {}\n");
        write(&r, "src/main.wj", "fn main() {}\n");
        assert_eq!(resolve_run_target(None, &r, None).unwrap().entry, r.join("server/main.wj"));
    }

    #[test]
    fn missing_manifest_is_a_clear_error() {
        let d = tempfile::tempdir().unwrap();
        let e = resolve_run_target(None, d.path(), None).unwrap_err();
        assert!(e.contains("could not find `wj.toml`"), "{e}");
    }
}
