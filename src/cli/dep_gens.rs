//! The `gen/` crates of a program's Windjammer source packages: generated before cargo runs, by the
//! compiled driver (`wj run --compiled`: every package the program reaches) and by the
//! interpreter's crate host (only the sibling packages a package's Rust half names,
//! `PkgHalves::build_siblings`).

use crate::cli::run::{build_quietly, Output};
use crate::package::graph::BuildStep;
use anyhow::Result;
use colored::*;
use std::path::{Path, PathBuf};

/// Build every Windjammer source package the program at `path` reaches
/// (`package::graph::build_order`: direct and transitive, dependencies before dependents) into its
/// `gen/` crate, which the generated `Cargo.toml` of every dependent then links (ADR-0010). A
/// package shared by two dependents (a diamond) is therefore one crate in the Cargo graph.
pub(crate) fn build_all(path: &Path, out: Output) -> Result<()> {
    let Some(root) = crate::module_system::project::find_manifest_dir(path) else {
        return Ok(());
    };
    let steps = crate::package::graph::build_order(&root).map_err(|e| anyhow::anyhow!(e))?;
    build_steps(&steps, None, out, &mut |m| crate::neprintln!("{m}"))
}

/// Build the `steps` of a graph (dependencies before dependents), or with `only` just those
/// packages and what they depend on. `note` receives the progress line of each package built. A
/// package is skipped when its `gen/` was written by this compiler and is newer than its sources
/// and than the `gen/` of each of its dependencies.
pub(crate) fn build_steps(
    steps: &[BuildStep],
    only: Option<&[PathBuf]>,
    out: Output,
    note: &mut dyn FnMut(&str),
) -> Result<()> {
    // `only`: those packages and what they depend on (a step's dependencies come before it, so one
    // backward pass)
    let mut needed: Vec<PathBuf> = only.map(<[_]>::to_vec).unwrap_or_default();
    if only.is_some() {
        for step in steps.iter().rev() {
            if needed.contains(&step.dir) {
                needed.extend(step.depends_on.iter().cloned());
            }
        }
    }
    let mut rebuilt: Vec<PathBuf> = Vec::new();
    for step in steps {
        if only.is_some() && !needed.contains(&step.dir) {
            continue;
        }
        let (Some(dep_root), Some(src)) = (step.node.root.clone(), step.node.source_root()) else {
            continue;
        };
        let gen = dep_root.join("gen");
        // Two `wj run` processes (other applications sharing this package) must not write one
        // `gen/` at once. The lock lives in the compiler's cache, so it needs no write
        // access to the dependency's own tree.
        let lock = std::fs::File::create(
            crate::cargo_cache::build_profile::run_workdir(&dep_root).join(".dep-gen.lock"),
        )?;
        lock.lock()?;
        let inputs = dependency_inputs_hash(&dep_root, &src, &step.depends_on);
        let dependency_rebuilt = step.depends_on.iter().any(|d| rebuilt.contains(d));
        // A `gen/` another compiler wrote (or one generated under the other lint mode) is
        // regenerated.
        let same_compiler = crate::compiler::incremental::is_compiler_stamp_fresh_for(&gen, true);
        let recorded = std::fs::read_to_string(gen.join(INPUTS_MARKER)).ok();
        let fresh = same_compiler
            && !dependency_rebuilt
            && recorded.as_deref().map(str::trim) == Some(inputs.as_str())
            && gen.join("Cargo.toml").is_file()
            && links_generated_crates(&gen, &step.depends_on);
        if !fresh {
            note(&format!(
                "{} dependency {} ({})",
                "Building".green().bold(),
                step.node.name,
                src.display()
            ));
            build_quietly(&src, &gen, crate::CompilationTarget::Rust, out)?;
            // recomputed: the build wrote `metadata.json`, which dependents hash
            let _ = std::fs::write(
                gen.join(INPUTS_MARKER),
                dependency_inputs_hash(&dep_root, &src, &step.depends_on),
            );
            rebuilt.push(step.dir.clone());
        }
        let _ = lock.unlock();
    }
    Ok(())
}

/// The file in a dependency's `gen/` that records the inputs it was generated from.
const INPUTS_MARKER: &str = ".wj-dep-inputs";

/// The source part of [`dependency_inputs_hash`]: a package's source files (names and contents, not
/// mtimes: a deleted, renamed or mtime-preserving-copied file changes it) and its `wj.toml`. Known
/// before the package is built, so a cache key can use it.
pub(crate) fn source_inputs_hash(dep_root: &Path, src: &Path) -> String {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_sources(&mut h, dep_root, src);
    format!("{:016x}", h.finish())
}

/// A digest of everything a dependency's `gen/` is a function of: its sources
/// ([`source_inputs_hash`]), the API files of the packages it depends on (`gen/metadata.json`), the
/// compiler, and the lint mode.
fn dependency_inputs_hash(
    dep_root: &Path,
    src: &Path,
    depends_on: &[std::path::PathBuf],
) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_sources(&mut h, dep_root, src);
    for d in depends_on {
        d.hash(&mut h);
        std::fs::read(d.join("gen").join("metadata.json"))
            .unwrap_or_default()
            .hash(&mut h);
    }
    crate::compiler::incremental::compiler_build_identity().hash(&mut h);
    true.hash(&mut h); // the lint mode of a run's dependency builds (`RUN_LINTS_WARN`)
    format!("{:016x}", h.finish())
}

fn hash_sources(h: &mut std::collections::hash_map::DefaultHasher, dep_root: &Path, src: &Path) {
    use std::hash::Hash;
    fn files(dir: &Path, top: bool, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                // the package's own generated output and build directories are not sources
                let skipped = top && p.file_name().is_some_and(|n| n == "gen" || n == "target");
                if !skipped
                    && !p
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                {
                    files(&p, false, out);
                }
            } else {
                out.push(p);
            }
        }
    }
    let mut list = Vec::new();
    files(src, true, &mut list);
    list.sort();
    for f in &list {
        f.strip_prefix(src).unwrap_or(f).hash(h);
        std::fs::read(f).unwrap_or_default().hash(h);
    }
    std::fs::read(dep_root.join("wj.toml"))
        .unwrap_or_default()
        .hash(h);
}

/// Does the generated manifest in `gen` link, for each of `dependencies` (already built), the crate
/// a manifest written now would link? A manifest written before a dependency had a `gen/` names a
/// copy derived elsewhere from the same sources, which Cargo treats as a second package of the same
/// name. Paths are compared as the files they name (canonical), so a symlinked, relative or
/// absolute spelling of one directory is one directory. "Written now" means by this run's
/// dependency build, whose lint mode (`RUN_LINTS_WARN`) this process does not have: it links a
/// `gen/` stamped `lints=warn`, which a strict build would not.
fn links_generated_crates(gen: &Path, dependencies: &[std::path::PathBuf]) -> bool {
    use crate::cargo_toml::dependency_management::{
        sanitize_path_for_toml, windjammer_package_build_dir_for,
    };
    let Ok(manifest) = std::fs::read_to_string(gen.join("Cargo.toml")) else {
        return false;
    };
    let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| std::path::PathBuf::from(p));
    let linked: Vec<std::path::PathBuf> = manifest
        .split("path = \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(canon)
        .collect();
    dependencies.iter().all(|d| {
        let wanted = windjammer_package_build_dir_for(
            sanitize_path_for_toml(&d.canonicalize().unwrap_or_else(|_| d.clone())),
            true,
        );
        linked.contains(&canon(&wanted))
    })
}
