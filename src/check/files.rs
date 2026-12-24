//! Discovery of the `.wj` files a `check` run covers.

use crate::module_system::fs_memo::FsMemo;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// All `.wj` files under `path` (a file or a directory), sorted for deterministic output.
pub fn collect(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(collect_scoped(path, false)?.0)
}

/// [`collect`] with what `memo` already knows: a run that collects the files of many entries of one source tree reads,
/// parses and canonicalizes each file once. The same files as `collect`.
pub fn collect_in(path: &Path, memo: &FsMemo) -> Result<Vec<PathBuf>> {
    Ok(collect_scoped_in(path, false, memo)?.0)
}

/// As `collect`, with what a directory walk left out (generated and ignored directories, `scope`); `no_ignore`
/// reads everything.
pub fn collect_scoped(path: &Path, no_ignore: bool) -> Result<(Vec<PathBuf>, super::scope::Scope)> {
    collect_scoped_in(path, no_ignore, &FsMemo::new())
}

fn collect_scoped_in(path: &Path, no_ignore: bool, memo: &FsMemo) -> Result<(Vec<PathBuf>, super::scope::Scope)> {
    let none = super::scope::Scope::default;
    if !path.exists() {
        bail!("Path does not exist: {}", path.display());
    }
    if path.is_file() {
        return Ok((if path.extension().is_some_and(|e| e == "wj") { program_of(path, memo) } else { Vec::new() }, none()));
    }
    super::scope::walk(path, no_ignore)
}

/// The files of the program the file `entry` starts. The crate root of a package (`main.wj` / `lib.wj`) is the whole
/// program of its source tree, as the interpreter and a project build see it; any other file (a script, a declared
/// binary, a module) is that file and every module it reaches (`module_system::script_modules`): unrelated `.wj`
/// files next to it are not part of it. Either way the set holds every file that is interpreted or compiled.
fn program_of(entry: &Path, memo: &FsMemo) -> Vec<PathBuf> {
    use crate::module_system::{project, script_modules, sources};
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(manifest) = project::find_manifest_dir(entry).filter(|_| entry.file_name().is_some_and(|n| n == "main.wj" || n == "lib.wj")) {
        let root = project::source_root_for(entry, Some(&manifest));
        out.extend(sources::program_sources(&root, entry).unwrap_or_default().into_iter().map(|f| f.file));
    }
    let mut seen: std::collections::HashSet<PathBuf> = out.iter().map(|f| memo.canon(f)).collect();
    for f in script_modules::reached_files_in(entry, memo) {
        let file = spelled_like(entry, f.file, memo);
        if seen.insert(memo.canon(&file)) {
            out.push(file);
        }
    }
    out.sort();
    out
}

/// `file` spelled from the directories `entry` is spelled with, so `wj check tools/t.wj` names `src/a.wj` and not its
/// absolute path.
fn spelled_like(entry: &Path, file: PathBuf, memo: &FsMemo) -> PathBuf {
    if entry.is_absolute() || !file.is_absolute() {
        return file;
    }
    entry
        .ancestors()
        .skip(1)
        .find_map(|a| {
            let dir = if a.as_os_str().is_empty() { Path::new(".") } else { a };
            file.strip_prefix(memo.canon_existing(dir)?).ok().map(|rel| a.join(rel))
        })
        .unwrap_or(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_build_dirs_and_sorts() {
        let dir = std::env::temp_dir().join(format!("wj_check_files_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("target/x.wj"), "").unwrap();
        std::fs::write(dir.join("src/b.wj"), "").unwrap();
        std::fs::write(dir.join("src/a.wj"), "").unwrap();
        std::fs::write(dir.join("src/notes.txt"), "").unwrap();
        let files = collect(&dir).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["a.wj", "b.wj"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
