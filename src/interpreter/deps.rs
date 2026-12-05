//! Windjammer dependencies loaded as source: the project's `wj.toml` graph (`package::graph`, the same
//! one the compiled build hands to Cargo), each library mounted as a top-level crate module.

use super::error::{ErrorKind, RuntimeError};
use super::project::{parse_files, LoadedFile};
use crate::module_system::sources::{program_sources, SourceFile};
use crate::package::graph::{self, DepKind};
use std::path::Path;

/// Dependencies of the project that contains `entry`.
#[derive(Default)]
pub struct Dependencies {
    /// `(crate name, files)` for every Windjammer dependency, loaded as source.
    pub windjammer: Vec<(String, Vec<LoadedFile>)>,
    /// Crate names of Rust dependencies (bridged per ADR-0023, never interpreted).
    pub rust: Vec<String>,
}

/// `with_dev`: the entry is a test, which also sees the project's `[dev-dependencies]` (not a dependency's).
/// `program`: the program's own files; a dependency without a library entry contributes the modules they reach.
pub fn dependency_sources(
    entry: &Path,
    with_dev: bool,
    program: &[LoadedFile],
    share: Option<&super::parse_share::ParseShare>,
) -> Result<Dependencies, RuntimeError> {
    let Some(root) = crate::module_system::project::find_manifest_dir(entry) else {
        return Ok(Dependencies::default());
    };
    let mut out: Vec<(String, Vec<LoadedFile>)> = Vec::new();
    let mut rust: Vec<String> = Vec::new();
    let mut libless: Vec<(String, std::path::PathBuf)> = Vec::new();
    // A dependency's own dependencies are mounted too (`wj_gitignore` calls `wj_glob::is_match`), each crate once.
    let mut pending = vec![root.clone()];
    let mut seen_roots: Vec<std::path::PathBuf> = vec![root];
    while let Some(project) = pending.pop() {
        let nodes = if with_dev && seen_roots.len() == 1 { graph::resolve_with_dev(&project) } else { graph::resolve(&project) }
            .map_err(|e| RuntimeError::new(ErrorKind::Semantic, e))?;
        for n in nodes.iter().filter(|n| n.kind == DepKind::Rust) {
            if !rust.contains(&n.crate_name()) {
                rust.push(n.crate_name());
            }
        }
        for n in nodes.into_iter().filter(|n| n.kind == DepKind::Windjammer) {
            let Some(src) = n.source_root() else { continue };
            if out.iter().any(|(name, _)| *name == n.crate_name()) {
                continue;
            }
            if let Some(dep_root) = n.root.as_ref().filter(|r| !seen_roots.contains(r)) {
                seen_roots.push(dep_root.clone());
                pending.push(dep_root.clone());
            }
            let Some(lib) = n.lib_entry() else {
                // no library entry (a hybrid package whose Rust `lib.rs` mounts the generated modules): its program
                // is the modules the code that uses it reaches, as the compiled build compiles what `lib.rs` declares
                if !libless.iter().any(|(name, _)| *name == n.crate_name()) {
                    libless.push((n.crate_name(), src));
                }
                continue;
            };
            let files = program_sources(&src, &lib).map_err(|e| RuntimeError::new(ErrorKind::Semantic, format!("dependency `{}`: {}", n.name, e)))?;
            out.push((n.crate_name(), parse_files(&files, share)?));
        }
    }
    let reached = reached_in_libless(&libless, program, &out, share)?;
    out.extend(reached);
    Ok(Dependencies { windjammer: out, rust })
}

/// The modules of the library-less dependencies `libless` (`(crate name, source root)`) that the program, the other
/// dependencies and the modules reached so far name through `use` / `mod` (`script_modules::referenced_modules`).
/// A file nothing names is not loaded, so a stray file in a dependency cannot break the program.
fn reached_in_libless(
    libless: &[(String, std::path::PathBuf)],
    program: &[LoadedFile],
    loaded: &[(String, Vec<LoadedFile>)],
    share: Option<&super::parse_share::ParseShare>,
) -> Result<Vec<(String, Vec<LoadedFile>)>, RuntimeError> {
    use crate::module_system::script_modules::{module_file, referenced_modules};
    use std::collections::HashSet;
    let mut files: Vec<Vec<LoadedFile>> = libless.iter().map(|_| Vec::new()).collect();
    if libless.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen: Vec<HashSet<Vec<String>>> = libless.iter().map(|_| HashSet::new()).collect();
    let mut wanted: Vec<(usize, Vec<String>)> = Vec::new();
    // `within`: the dependency the file belongs to (its paths may also be its own modules)
    let scan = |items: &[crate::parser::Item<'_>], base: &[String], within: Option<usize>, wanted: &mut Vec<(usize, Vec<String>)>| {
        let mut refs = Vec::new();
        referenced_modules(items, base, &mut refs);
        for p in refs {
            if let Some(i) = p.first().and_then(|h| libless.iter().position(|(n, _)| n == h)) {
                wanted.push((i, p[1..].to_vec()));
            }
            if let Some(i) = within {
                wanted.push((i, p));
            }
        }
    };
    for f in program.iter().chain(loaded.iter().flat_map(|(_, fs)| fs)) {
        scan(&f.program.items, &f.module_path, None, &mut wanted);
    }
    while let Some((i, path)) = wanted.pop() {
        let (name, src) = &libless[i];
        for k in 1..=path.len() {
            let prefix = path[..k].to_vec();
            if seen[i].contains(&prefix) {
                continue;
            }
            let Some(file) = module_file(src, &prefix) else {
                if src.join(prefix.join("/")).is_dir() {
                    continue; // a directory module without mod.wj: keep walking
                }
                break;
            };
            seen[i].insert(prefix.clone());
            if crate::test_module_gate::is_test_source_path(file.strip_prefix(src).unwrap_or(&file)) {
                break;
            }
            let source = SourceFile { module_path: prefix.clone(), file };
            let mut parsed = parse_files(std::slice::from_ref(&source), share)
                .map_err(|mut e| {
                    e.message = format!("dependency `{name}`: {}", e.message);
                    e
                })?;
            if let Some(f) = parsed.pop() {
                scan(&f.program.items, &prefix, Some(i), &mut wanted);
                files[i].push(f);
            }
        }
    }
    Ok(libless.iter().zip(files).map(|((n, _), fs)| (n.clone(), fs)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn dependencies_of_dependencies_are_mounted_once() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "app/wj.toml", "[package]\nname = \"app\"\n\n[dependencies]\nwj_a = { path = \"../a/build\" }\nwj_b = { path = \"../b\" }\n");
        write(r, "app/src/main.wj", "fn main() {}\n");
        write(r, "a/wj.toml", "[package]\nname = \"a\"\n\n[lib]\n\n[dependencies]\nwj_b = { path = \"../b/build\" }\n");
        write(r, "a/src/lib.wj", "pub fn f() -> int { wj_b::g() }\n");
        write(r, "a/build/Cargo.toml", "[package]\nname = \"a\"\n");
        write(r, "b/wj.toml", "[package]\nname = \"b\"\n\n[lib]\n");
        write(r, "b/src/lib.wj", "pub fn g() -> int { 1 }\n");
        let deps = dependency_sources(&r.join("app/src/main.wj"), false, &[], None).unwrap();
        let mut names: Vec<&str> = deps.windjammer.iter().map(|(n, _)| n.as_str()).collect();
        names.sort();
        assert_eq!(names, ["wj_a", "wj_b"]);
        assert!(deps.rust.is_empty());
    }
}
