//! Path discovery, transitive dependency propagation, and external crate resolution.

use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

/// Convert path to string suitable for Cargo.toml (absolute, forward-slash, no Windows \\?\ prefix)
pub(crate) fn path_to_toml_string(path: &Path) -> String {
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    sanitize_path_for_toml(&abs)
}

/// Sanitize a path for use in TOML string values:
/// - Strip Windows extended-length prefix (\\?\)
/// - Convert backslashes to forward slashes (valid in Cargo.toml on all platforms)
pub(crate) fn sanitize_path_for_toml(path: &Path) -> String {
    let s = path.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.replace('\\', "/")
}

/// Find windjammer-runtime path for Cargo.toml dependency
pub(crate) fn find_windjammer_runtime_path() -> PathBuf {
    find_windjammer_runtime_path_with(None)
}

/// Like [`find_windjammer_runtime_path`], honoring an explicit override
/// (`CompilerConfig::runtime_path`) when it points at a crate.
pub(crate) fn find_windjammer_runtime_path_with(override_path: Option<&Path>) -> PathBuf {
    if let Some(p) = override_path {
        if p.join("Cargo.toml").exists() {
            return p.to_path_buf();
        }
    }

    // Installed/embedded runtime crate (baked into the binary, materialized into the
    // wj cache). Never discovered via the cwd, the checkout the binary was built from,
    // or directories next to the executable.
    // Persistent root: the compiled runtime lives in the shared cargo tree, so its source must outlive OS temp purges.
    let root = crate::cargo_cache::cache_root().join("embedded");
    crate::embedded_assets::materialize_in(crate::embedded_assets::Asset::RuntimeCrate, &root)
        .unwrap_or_else(|e| panic!("cannot materialize embedded windjammer-runtime: {e}"))
}

pub(crate) fn dep_spec_to_cargo_line_with_base(
    name: &str,
    spec: &crate::config::DependencySpec,
    base_dir: Option<&Path>,
) -> String {
    match spec {
        crate::config::DependencySpec::Simple(version) => {
            format!("{} = \"{}\"", name, version)
        }
        crate::config::DependencySpec::Detailed {
            version,
            features,
            path,
            git,
            branch,
            package,
            registry: _,
            rev,
        } => {
            let mut parts = Vec::new();
            if let Some(v) = version {
                parts.push(format!("version = \"{}\"", v));
            }
            if let Some(f) = features {
                let feat_str: Vec<String> = f.iter().map(|s| format!("\"{}\"", s)).collect();
                parts.push(format!("features = [{}]", feat_str.join(", ")));
            }
            if let Some(p) = path {
                let resolved = windjammer_package_build_dir(resolve_dep_path_for_gen_manifest(&crate::package::graph::expand_path_vars(p).unwrap_or_else(|_| p.clone()), base_dir));
                parts.push(format!("path = \"{}\"", resolved));
                // Cargo matches a dependency to a package by name. A generated Windjammer crate is named with
                // underscores (`foo_core`) whatever its `wj.toml` says (`foo-core`), so the name the crate at
                // this path declares is stated when it is not the dependency's key.
                if package.is_none() {
                    if let Some(declared) = declared_package_other_than(name, Path::new(&resolved)) {
                        parts.push(format!("package = \"{declared}\""));
                    }
                }
            }
            if let Some(g) = git {
                parts.push(format!("git = \"{}\"", g));
            }
            if let Some(b) = branch {
                parts.push(format!("branch = \"{}\"", b));
            }
            if let Some(r) = rev {
                parts.push(format!("rev = \"{}\"", r));
            }
            if let Some(pkg) = package {
                parts.push(format!("package = \"{}\"", pkg));
            }
            format!("{} = {{ {} }}", name, parts.join(", "))
        }
    }
}

/// The package name the crate in `dir` declares, when it is not `key` to the letter. Cargo compares names exactly (`ui-kit` is
/// not `ui_kit`), so a dependency line that does not state the difference finds "no matching package".
pub(crate) fn declared_package_other_than(key: &str, dir: &Path) -> Option<String> {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    super::toml_generation::read_package_name_from_package_section(&manifest).filter(|declared| declared != key)
}

/// `key = { path = "dir" }`, with the package name when the crate in `dir` declares another one.
pub(crate) fn path_dependency_line(key: &str, dir: &Path) -> String {
    let package = declared_package_other_than(key, dir).map(|p| format!(", package = \"{p}\"")).unwrap_or_default();
    format!("{key} = {{ path = \"{}\"{package} }}", sanitize_path_for_toml(dir))
}

/// A path dependency on a Windjammer *source* package (`wj.toml`, no `Cargo.toml`) links its generated crate
/// in `gen/` (written by `wj build <dep>/src -o <dep>/gen`, which `wj run --compiled` does for every
/// Windjammer dependency first). Other paths are returned unchanged.
pub(crate) fn windjammer_package_build_dir(resolved: String) -> String {
    package_build_dir(resolved, crate::compiler::incremental::is_compiler_stamp_fresh)
}

/// [`windjammer_package_build_dir`] for a build whose lint mode is stated by the caller: `wj run --compiled` asks in
/// its own (strict) process what the manifest its dependency builds write (with lint errors as warnings) links.
pub(crate) fn windjammer_package_build_dir_for(resolved: String, warn_build: bool) -> String {
    package_build_dir(resolved, |gen| crate::compiler::incremental::is_compiler_stamp_fresh_for(gen, warn_build))
}

fn package_build_dir(resolved: String, gen_usable: impl Fn(&Path) -> bool) -> String {
    let dir = Path::new(&resolved);
    if !dir.join("wj.toml").is_file() || dir.join("Cargo.toml").is_file() {
        return resolved;
    }
    // `gen/` counts when this build may use it: a strict build (`wj build`) does not link a crate generated with lint
    // errors downgraded to warnings (`wj run`), it derives the crate from the sources like a fresh checkout.
    let gen = dir.join("gen");
    if gen.join("Cargo.toml").is_file() && gen_usable(&gen) {
        return sanitize_path_for_toml(&gen);
    }
    // No generated crate of its own: the crate derived from its sources for this build (its signatures).
    let source_dir = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let derived = std::fs::read_to_string(crate::cargo_cache::path_dep_crate_index(&source_dir)).ok().map(std::path::PathBuf::from);
    match derived.filter(|d| d.join("Cargo.toml").is_file()) {
        Some(d) => sanitize_path_for_toml(&d),
        None => resolved,
    }
}

/// Rewrite a path-dep string so it is valid from a generated `gen/Cargo.toml`.
fn resolve_dep_path_for_gen_manifest(path_str: &str, base_dir: Option<&Path>) -> String {
    let p = Path::new(path_str);
    if p.is_absolute() {
        return sanitize_path_for_toml(p);
    }
    let Some(base) = base_dir else {
        return path_str.to_string();
    };
    let joined = base.join(p);
    let abs = joined.canonicalize().unwrap_or(joined);
    sanitize_path_for_toml(&abs)
}

/// Read source project's Cargo.toml and propagate dependencies that aren't already present.
/// This ensures FFI dependencies (wgpu, bytemuck, rapier3d, etc.) are available in the
/// generated build's Cargo.toml without requiring the user to manually copy them.
pub(crate) fn propagate_source_cargo_deps(
    source_dir: &Path,
    existing_deps: &[String],
) -> Vec<String> {
    use std::collections::HashSet;

    let skip_crates: HashSet<&str> = ["windjammer", "windjammer-runtime", "windjammer_runtime"]
        .into_iter()
        .collect();

    let candidates = [
        source_dir.join("Cargo.toml"),
        source_dir
            .parent()
            .map(|p| p.join("Cargo.toml"))
            .unwrap_or_default(),
    ];

    let cargo_path = candidates.iter().find(|p| p.exists());
    let cargo_path = match cargo_path {
        Some(p) => p,
        None => return Vec::new(),
    };
    let cargo_dir = cargo_path.parent().unwrap_or(source_dir);

    let content = match fs::read_to_string(cargo_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    let mut propagated = Vec::new();
    let mut in_deps = false;

    for line in content.lines() {
        let trimmed = line.trim();

        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]";
            continue;
        }

        if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let dep_name = match trimmed.split(['=', ' ']).next() {
            Some(n) => n.trim(),
            None => continue,
        };

        if dep_name.is_empty() {
            continue;
        }

        if skip_crates.contains(dep_name) {
            continue;
        }

        let already_present = existing_deps
            .iter()
            .any(|d| d.starts_with(dep_name) || d.starts_with(&dep_name.replace('-', "_")));

        if !already_present {
            propagated.push(rewrite_propagated_dep_line(trimmed, cargo_dir));
        }
    }

    propagated
}

/// Absolute-ize `path = "..."` in a propagated Cargo.toml dependency line.
fn rewrite_propagated_dep_line(line: &str, cargo_dir: &Path) -> String {
    let Some(path_start) = line.find("path = \"") else {
        return line.to_string();
    };
    let value_start = path_start + "path = \"".len();
    let Some(rel_end) = line[value_start..].find('"') else {
        return line.to_string();
    };
    let rel = &line[value_start..value_start + rel_end];
    let resolved = resolve_dep_path_for_gen_manifest(rel, Some(cargo_dir));
    format!(
        "{}{}{}",
        &line[..value_start],
        resolved,
        &line[value_start + rel_end..]
    )
}

/// Scan generated .rs files for `use <crate>::...` imports and resolve crate paths.
pub(crate) fn detect_external_crate_deps(output_dir: &Path, source_dir: &Path) -> Vec<String> {
    use std::collections::HashSet;

    let builtin_crates: HashSet<&str> = [
        "std",
        "core",
        "alloc",
        "crate",
        "self",
        "super",
        "windjammer_runtime",
        "windjammer",
        "serde",
        "serde_core",
        "smallvec",
        "glob",
        "typenum",
        "bytemuck",
    ]
    .into_iter()
    .collect();

    let output_pkg_name = {
        let p = output_dir.join("Cargo.toml");
        read_package_name(&p)
            .map(|n| n.replace('-', "_"))
            .unwrap_or_default()
    };

    let mut external_crates: HashSet<String> = HashSet::new();

    if let Ok(entries) = walk_rs_files(output_dir) {
        for path in entries {
            if let Ok(content) = fs::read_to_string(&path) {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("use ") {
                        if let Some(crate_name) = rest.split("::").next() {
                            let crate_name = crate_name.trim().trim_start_matches('{');
                            if !crate_name.is_empty()
                                && !builtin_crates.contains(crate_name)
                                && crate_name != output_pkg_name
                                && crate_name.chars().next().is_some_and(|c| c.is_alphabetic())
                            {
                                external_crates.insert(crate_name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut deps = Vec::new();
    for crate_name in &external_crates {
        if let Some(dep_line) = resolve_crate_path(crate_name, source_dir, output_dir) {
            deps.push(dep_line);
        }
    }
    deps
}

/// Resolve the on-disk directory for an external crate (folder with `Cargo.toml`).
pub(crate) fn resolve_crate_dir(
    crate_name: &str,
    source_dir: &Path,
    output_dir: &Path,
) -> Option<PathBuf> {
    let line = resolve_crate_path(crate_name, source_dir, output_dir)?;
    let marker = "path = \"";
    let start = line.find(marker)? + marker.len();
    let end = start + line[start..].find('"')?;
    Some(PathBuf::from(&line[start..end]))
}

pub(crate) fn walk_rs_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, files);
                } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                    files.push(path);
                }
            }
        }
    }
    walk(dir, &mut files);
    Ok(files)
}

/// Attempt to find the crate's path on disk for path-based dependency.
///
/// Searches upward from `source_dir` (up to 5 levels) and checks each
/// ancestor's subdirectories (up to 2 levels deep) for a matching
/// `Cargo.toml`. Uses absolute paths so relative `source_dir` values
/// (e.g. `"src"`) don't limit traversal depth. Skips any match that
/// points to `output_dir` itself to prevent cyclic self-dependencies.
pub(crate) fn resolve_crate_path(
    crate_name: &str,
    source_dir: &Path,
    output_dir: &Path,
) -> Option<String> {
    let hyphenated = crate_name.replace('_', "-");

    let abs_source = source_dir.canonicalize().unwrap_or_else(|_| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(source_dir)
    });

    let mut current = abs_source.clone();
    for _ in 0..5 {
        if let Some(found) = try_find_crate_at(&current, &hyphenated, crate_name, output_dir) {
            return Some(found);
        }
        if !current.pop() {
            break;
        }
    }

    None
}

/// Check `root` and its immediate subdirectories for `<hyphenated>/Cargo.toml`.
pub(crate) fn try_find_crate_at(
    root: &Path,
    hyphenated: &str,
    crate_name: &str,
    output_dir: &Path,
) -> Option<String> {
    // Direct child: <root>/<hyphenated>/Cargo.toml
    if let Some(dep) = check_cargo_toml(&root.join(hyphenated), crate_name, output_dir) {
        return Some(dep);
    }
    // Compiled output variant: <root>/<hyphenated>/src/Cargo.toml
    let src_variant = root.join(hyphenated).join("src");
    if let Some(dep) = check_cargo_toml(&src_variant, crate_name, output_dir) {
        return Some(dep);
    }
    // One level deeper: <root>/*/<hyphenated>/Cargo.toml
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                if let Some(dep) = check_cargo_toml(&child.join(hyphenated), crate_name, output_dir)
                {
                    return Some(dep);
                }
            }
        }
    }
    None
}

/// If `crate_dir/Cargo.toml` exists, produce a dependency line for it.
/// `output_dir` is the directory we're generating into — we must never add
/// a dependency that points back to it (that would create a cyclic package).
pub(crate) fn check_cargo_toml(
    crate_dir: &Path,
    crate_name: &str,
    output_dir: &Path,
) -> Option<String> {
    let cargo_toml = crate_dir.join("Cargo.toml");
    if !cargo_toml.exists() {
        return None;
    }
    let abs = crate_dir
        .canonicalize()
        .unwrap_or_else(|_| crate_dir.to_path_buf());
    let abs_output = output_dir
        .canonicalize()
        .unwrap_or_else(|_| output_dir.to_path_buf());
    if abs == abs_output {
        return None;
    }
    let actual_pkg = read_package_name(&cargo_toml).unwrap_or_else(|| crate_name.to_string());
    let same_crate = actual_pkg.replace('-', "_") == crate_name;
    let key = if same_crate { crate_name.replace('_', "-") } else { crate_name.to_string() };
    Some(path_dependency_line(&key, &abs))
}

pub(crate) fn read_package_name(cargo_toml_path: &Path) -> Option<String> {
    let content = fs::read_to_string(cargo_toml_path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("name") {
            return trimmed.split('"').nth(1).map(|s| s.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn find_runtime_ignores_cwd_and_checkout() {
        let found = find_windjammer_runtime_path();

        let manifest = fs::read_to_string(found.join("Cargo.toml")).unwrap();
        assert!(manifest.contains("windjammer-runtime"), "{manifest}");
        assert!(!found.starts_with(env!("CARGO_MANIFEST_DIR")));
    }

    #[test]
    fn find_runtime_respects_explicit_runtime_path_override() {
        let compiler_runtime =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("crates/windjammer-runtime");
        let temp = tempfile::TempDir::new().expect("tempdir");
        let fake = temp.path().join("runtime");
        fs::create_dir_all(&fake).expect("mkdir");
        fs::write(
            fake.join("Cargo.toml"),
            "[package]\nname = \"windjammer-runtime\"\n",
        )
        .expect("write");

        let found = find_windjammer_runtime_path_with(Some(&fake));

        assert_eq!(found, fake);

        // Restore default path discovery for other tests
        let _ = compiler_runtime;
    }
}
