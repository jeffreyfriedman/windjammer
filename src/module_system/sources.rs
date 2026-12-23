//! Which `.wj` files make up a program, and where each sits in the module tree.
//!
//! One walker for every consumer: the compiler's project build (`compiler::find_wj_files`), the
//! resolver (`resolve::module_path_from_file`) and the interpreter's project loader. Interpreted and
//! compiled runs therefore see the same files under the same module paths by construction.

use std::path::{Path, PathBuf};

/// Directory names never searched for sources (build output, VCS, vendored JS).
pub const SKIPPED_DIRS: [&str; 5] = ["build", "gen", "target", ".git", "node_modules"];

/// Every `.wj` file under `dir` (recursive, sorted), skipping [`SKIPPED_DIRS`].
pub fn wj_files_under(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    walk(dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("wj") {
            files.push(path);
        } else if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !SKIPPED_DIRS.contains(&name) {
                walk(&path, files)?;
            }
        }
    }
    Ok(())
}

/// The `.wj` files a build or run of `path` starts from: every file under a directory, the whole directory of a
/// `mod.wj`, or a lone file.
pub fn entry_files(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    if path.is_file() {
        if path.extension().and_then(|s| s.to_str()) == Some("wj") {
            match path.parent().filter(|_| path.file_name().and_then(|n| n.to_str()) == Some("mod.wj")) {
                Some(parent) => files = wj_files_under(parent)?,
                None => files.push(path.to_path_buf()),
            }
        }
    } else if path.is_dir() {
        files = wj_files_under(path)?;
    }
    files.sort();
    Ok(files)
}

/// A build of one file includes the sibling modules it imports (`use name::...` with `name.wj` or `name/mod.wj`
/// beside it), transitively: a program with imports has no other compiled form.
pub fn with_sibling_imports(path: &Path, mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    if !path.is_file() || files.len() != 1 || path.file_name().and_then(|n| n.to_str()) == Some("mod.wj") {
        return files;
    }
    let Some(dir) = path.parent().map(|d| if d.as_os_str().is_empty() { Path::new(".") } else { d }) else { return files };
    let mut queue = vec![path.to_path_buf()];
    while let Some(file) = queue.pop() {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for line in text.lines() {
            let l = line.trim_start();
            let Some(rest) = l.strip_prefix("use ").or_else(|| l.strip_prefix("pub use ")) else { continue };
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if name.is_empty() {
                continue;
            }
            let found = [dir.join(format!("{name}.wj")), dir.join(&name).join("mod.wj")].into_iter().find(|p| p.is_file());
            if let Some(f) = found {
                if !files.contains(&f) {
                    files.push(f.clone());
                    queue.push(f);
                }
            }
        }
    }
    files.sort();
    files
}

/// The `.wj` files a compiled build of `path` translates (the module graph): [`entry_files`] plus, for a lone file,
/// the sibling modules its `use` declarations reach. `wj build` declares exactly these modules, and `wj test`
/// declares the same ones in its harness crate.
pub fn build_inputs(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(with_sibling_imports(path, entry_files(path)?))
}

/// One source file of a program and its module path (`[]` = crate root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub module_path: Vec<String>,
    pub file: PathBuf,
}

/// The files of the program rooted at `entry` inside `source_root`, entry first.
///
/// Excluded (they are not modules of this binary): test sources (`*_test.wj`, `tests/`), and any
/// sub-directory that holds its own `main.wj` (another binary, e.g. `cmd/tool/main.wj`) or sits under
/// `bin/` (Cargo-style `src/bin/*.wj`). Module paths follow [`crate::resolve::module_path_from_file`].
pub fn program_sources(source_root: &Path, entry: &Path) -> std::io::Result<Vec<SourceFile>> {
    let entry_canon = canon(entry);
    let mut out = vec![SourceFile {
        module_path: Vec::new(),
        file: entry.to_path_buf(),
    }];
    for f in wj_files_under(source_root)? {
        if canon(&f) == entry_canon || is_excluded(source_root, &f) {
            continue;
        }
        let rel = f.strip_prefix(source_root).unwrap_or(&f);
        // the crate root is the entry; other root-level `main.wj`/`lib.wj` are not modules of it
        if rel.parent().is_none_or(|p| p.as_os_str().is_empty())
            && matches!(rel.to_str(), Some("main.wj") | Some("lib.wj"))
        {
            continue;
        }
        out.push(SourceFile {
            module_path: crate::resolve::module_path_from_file(source_root, &f),
            file: f,
        });
    }
    Ok(out)
}

/// The package a test file runs in: its source root (`<project>/src` when it exists, else the project directory) and
/// crate root. `None` for a file outside any project, in a project without a crate root, or the crate root itself.
pub fn package_crate_root(file: &Path) -> Option<(PathBuf, PathBuf)> {
    let project = super::project::find_manifest_dir(file)?;
    let src = project.join(super::project::PACKAGE_SOURCE_DIR);
    let root = if src.is_dir() { src } else { project };
    let entry = ["lib.wj", "main.wj", "mod.wj"].iter().map(|n| root.join(n)).find(|e| e.is_file())?;
    (canon(&entry) != canon(file)).then_some((root, entry))
}

/// The crate a test file runs in when no `wj.toml` is above it: the topmost directory of the unbroken chain of
/// `mod.wj` files that holds the file's own directory (`src/mod.wj`, `src/m/mod.wj`, a test in `src/m/`), and its
/// `mod.wj`. `None` when a manifest decides (`package_crate_root`), when the file's directory has no `mod.wj`, or when
/// that directory is itself the top (a lone folder is a script).
pub fn tree_crate_root(file: &Path) -> Option<(PathBuf, PathBuf)> {
    if super::project::find_manifest_dir(file).is_some() {
        return None;
    }
    let file = canon(file);
    let dir = file.parent()?;
    let mut top = dir;
    while top.join("mod.wj").is_file() {
        match top.parent() {
            Some(p) if p.join("mod.wj").is_file() => top = p,
            _ => break,
        }
    }
    let entry = top.join("mod.wj");
    (top != dir && dir.join("mod.wj").is_file() && entry.is_file() && canon(&entry) != file)
        .then(|| (top.to_path_buf(), entry))
}

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

fn is_excluded(source_root: &Path, file: &Path) -> bool {
    if crate::test_module_gate::is_test_source_path(file.strip_prefix(source_root).unwrap_or(file)) {
        return true;
    }
    let rel = file.strip_prefix(source_root).unwrap_or(file);
    let mut dir = source_root.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (i, c) in comps.iter().enumerate() {
        if i + 1 == comps.len() {
            break;
        }
        dir.push(c);
        if c.as_os_str() == "bin" && i == 0 {
            return true;
        }
        if dir.join("main.wj").is_file() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "fn main() {}\n").unwrap();
    }

    fn paths(v: &[SourceFile]) -> Vec<String> {
        v.iter().map(|s| s.module_path.join("::")).collect()
    }

    #[test]
    fn program_sources_maps_files_to_module_paths_and_skips_other_roots() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for f in [
            "main.wj",
            "greet.wj",
            "util/mod.wj",
            "util/math.wj",
            "plain/a.wj",
            "greet_test.wj",
            "tests/t.wj",
            "bin/tool.wj",
            "cmd/other/main.wj",
            "cmd/other/helper.wj",
            "target/x.wj",
        ] {
            touch(r, f);
        }
        let got = program_sources(r, &r.join("main.wj")).unwrap();
        assert_eq!(got[0].module_path, Vec::<String>::new());
        let mut p = paths(&got[1..]);
        p.sort();
        assert_eq!(p, vec!["greet", "plain::a", "util", "util::math"]);
    }
}
