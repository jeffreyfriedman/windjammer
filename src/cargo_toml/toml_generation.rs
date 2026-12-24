//! Assembling `[package]`, `[dependencies]`, and target sections for generated Cargo.toml files.

use crate::compiler::write_if_changed;
use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

use super::dependency_management::{
    dep_spec_to_cargo_line_with_base, detect_external_crate_deps, find_windjammer_runtime_path_with,
    path_to_toml_string, propagate_source_cargo_deps, walk_rs_files,
};
use super::feature_management::{wasm_output_needs_runtime, WEB_SYS_CARGO_FEATURES};

/// Scan generated `.rs` files to determine which windjammer-runtime features are needed.
fn detect_runtime_features(output_dir: &Path, runtime_dir: &Path) -> Vec<String> {
    let mut features = Vec::new();
    let mut uses_db = false;
    let mut uses_server = false;
    let mut sources = Vec::new();

    if let Ok(entries) = walk_rs_files(output_dir) {
        for path in entries {
            if let Ok(content) = fs::read_to_string(&path) {
                if content.contains("windjammer_runtime::db")
                    || content.contains("use crate::db")
                    || content.contains("sqlx::")
                {
                    uses_db = true;
                }
                if content.contains("tower::") || content.contains("tower_http::") {
                    uses_server = true;
                }
                sources.push(content);
            }
        }
    }

    if uses_db {
        features.push("db".to_string());
    }
    if uses_server {
        features.push("server".to_string());
    }
    let map = super::runtime_features::FeatureMap::load(runtime_dir);
    features.extend(super::runtime_features::runtime_features(
        map.as_ref(),
        sources.iter().map(|s| s.as_str()),
    ));
    features.sort();
    features.dedup();
    features
}

/// Search for `wj.toml` starting from `source_dir` and walking up parents.
/// Returns `(config, directory containing wj.toml)` when found.
pub(crate) fn find_wj_config(source_dir: &Path) -> crate::config::WjConfig {
    find_wj_config_with_dir(source_dir).0
}

pub(crate) fn find_wj_config_with_dir(
    source_dir: &Path,
) -> (crate::config::WjConfig, Option<PathBuf>) {
    let mut dir = source_dir;
    loop {
        let candidate = dir.join("wj.toml");
        if candidate.exists() {
            if let Ok(cfg) = crate::config::WjConfig::load_from_file(&candidate) {
                return (cfg, Some(dir.to_path_buf()));
            }
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent,
            _ => break,
        }
    }
    (crate::config::WjConfig::default(), None)
}

pub(crate) fn write_cargo_toml(
    output_dir: &Path,
    source_dir: &Path,
    lib_or_bin_section: &str,
    config: &crate::compiler_config::CompilerConfig,
) -> Result<()> {
    let lib_or_bin_section = crate::cargo_cache::build_profile::own_bin_names(output_dir, lib_or_bin_section);
    let (wj_config, wj_dir) = find_wj_config_with_dir(source_dir);

    let runtime_path = find_windjammer_runtime_path_with(config.runtime_path.as_deref());
    let runtime_path_str = path_to_toml_string(&runtime_path);

    let runtime_features = detect_runtime_features(output_dir, &runtime_path);
    let runtime_dep = if runtime_features.is_empty() {
        format!(
            "windjammer-runtime = {{ path = \"{}\", default-features = false }}",
            runtime_path_str
        )
    } else {
        format!(
            "windjammer-runtime = {{ path = \"{}\", default-features = false, features = [{}] }}",
            runtime_path_str,
            runtime_features
                .iter()
                .map(|f| format!("\"{}\"", f))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    // Only the default dependencies the generated code names (docs/economics C2): an unused runtime still costs a cold
    // build of its whole dependency tree (59 crates), although rustc never links it.
    let used = names_default_deps(output_dir);
    let mut deps = Vec::new();
    if used.runtime {
        deps.push(runtime_dep);
    }
    if used.smallvec {
        deps.push("smallvec = \"1.13\"".to_string());
    }
    if used.serde {
        deps.push("serde = { version = \"1.0\", features = [\"derive\"] }".to_string());
    }

    // Crates the generated code imports, found by folder name. One that wj.toml declares is not guessed: its declaration
    // says where it is and under which name (`-` and `_` are one name).
    let crate_of = |name: &str| name.trim().replace('-', "_");
    let declared: std::collections::HashSet<String> = wj_config.dependencies.keys().map(|k| crate_of(k)).collect();
    let mut external_deps = detect_external_crate_deps(output_dir, source_dir);
    external_deps.retain(|line| !line.split('=').next().is_some_and(|key| declared.contains(&crate_of(key))));
    external_deps.sort();
    deps.extend(external_deps);

    // Propagate dependencies from source project's Cargo.toml (FFI deps, etc.)
    let propagated = propagate_source_cargo_deps(source_dir, &deps);
    deps.extend(propagated);

    // Merge dependencies declared in wj.toml
    let existing_dep_names: std::collections::HashSet<String> = deps
        .iter()
        .filter_map(|d| d.split('=').next().map(crate_of))
        .collect();
    // Sorted: the generated Cargo.toml must not depend on HashMap iteration order.
    let mut wj_deps: Vec<_> = wj_config.dependencies.iter().collect();
    wj_deps.sort_by(|a, b| a.0.cmp(b.0));
    for (name, spec) in wj_deps {
        if !existing_dep_names.contains(&crate_of(name)) {
            deps.push(dep_spec_to_cargo_line_with_base(
                name,
                spec,
                wj_dir.as_deref(),
            ));
        }
    }

    let project_name = infer_project_name(source_dir);
    let inferred_snake = project_name.replace('-', "_");
    let config_name = wj_config
        .project
        .as_ref()
        .map(|p| &p.name)
        .filter(|n| !n.is_empty())
        .or_else(|| {
            let n = &wj_config.package.name;
            if n.is_empty() {
                None
            } else {
                Some(n)
            }
        });
    let package_name = if let Some(name) = config_name {
        name.replace('-', "_")
    } else {
        resolve_package_name_with_existing_cargo(output_dir, &inferred_snake)
    };

    // Filter out self-referencing dependencies (crate depending on itself).
    let package_name_underscore = package_name.replace('-', "_");
    deps.retain(|dep| {
        let dep_name = dep.split('=').next().unwrap_or("").trim();
        let dep_name_underscore = dep_name.replace('-', "_");
        dep_name_underscore != package_name_underscore
    });

    let deps_section = format!("[dependencies]\n{}\n\n", deps.join("\n"));

    // Build [dev-dependencies] section from wj.toml
    let dev_deps_section = if wj_config.dev_dependencies.is_empty() {
        String::new()
    } else {
        let lines: Vec<String> = wj_config
            .dev_dependencies
            .iter()
            .map(|(name, spec)| dep_spec_to_cargo_line_with_base(name, spec, wj_dir.as_deref()))
            .collect();
        format!("[dev-dependencies]\n{}\n\n", lines.join("\n"))
    };

    let release_profile = wj_config.release_profile_section(config.unchecked_arithmetic, wj_dir.as_deref());

    let cargo_toml = format!(
        r#"{}
[package]
name = "{}"
version = "{}"
edition = "2021"
{}
# Prevent this from being treated as part of parent workspace
[workspace]

# The spec says an overflowing or dividing-by-zero constant expression panics at run time;
# rustc would reject the generated program instead (deny-by-default lints).
[lints.rust]
arithmetic_overflow = "allow"
unconditional_panic = "allow"

{}{}{}{}"#,
        super::GENERATED_HEADER_LINE, package_name, crate::cargo_cache::crate_version(output_dir), super::generated_marker_section(), deps_section, dev_deps_section, lib_or_bin_section, release_profile
    );

    let cargo_toml_path = output_dir.join("Cargo.toml");
    write_if_changed(&cargo_toml_path, &cargo_toml)?;

    Ok(())
}

/// Relative path to the crate root Rust file for a `cdylib` WASM build.
pub(crate) fn resolve_wasm_lib_path(output_dir: &Path) -> Result<String> {
    if output_dir.join("lib.rs").exists() {
        return Ok("lib.rs".to_string());
    }
    if output_dir.join("mod.rs").exists() {
        return Ok("mod.rs".to_string());
    }

    let mut top_level: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(output_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name != "main.rs" {
                    top_level.push(p);
                }
            }
        }
    }
    top_level.sort();
    if let Some(p) = top_level.first() {
        return Ok(p
            .file_name()
            .expect("wasm lib path")
            .to_string_lossy()
            .into_owned());
    }

    let all = walk_rs_files(output_dir)?;
    if all.len() == 1 {
        let rel = all[0].strip_prefix(output_dir)?;
        return Ok(rel.to_string_lossy().replace('\\', "/"));
    }
    for p in &all {
        if p.file_name().and_then(|s| s.to_str()) == Some("lib.rs") {
            let rel = p.strip_prefix(output_dir)?;
            return Ok(rel.to_string_lossy().replace('\\', "/"));
        }
    }

    if all.is_empty() {
        anyhow::bail!("No Rust sources found under output dir for WASM Cargo.toml");
    }
    anyhow::bail!(
        "Cannot pick a single WASM library entry point among {} Rust files",
        all.len()
    )
}

/// getrandom 0.3 (via bcrypt/argon2, i.e. the runtime's `crypto` group) refuses wasm32-unknown-unknown unless the
/// `wasm_js` backend is both enabled as a feature and selected with a cfg flag. Emitted only when crypto is pulled in.
pub(crate) const WASM_GETRANDOM_SECTION: &str = "\n[target.'cfg(target_arch = \"wasm32\")'.dependencies]\ngetrandom = { version = \"0.3\", features = [\"wasm_js\"] }\n";
pub(crate) fn wasm_getrandom_config() -> String {
    format!("{}\n[target.wasm32-unknown-unknown]\nrustflags = [\"--cfg\", \"getrandom_backend=\\\"wasm_js\\\"\"]\n", super::GENERATED_HEADER_LINE)
}

/// Generate `Cargo.toml` for `--target wasm` builds produced by `compiler::build_project_ext`.
///
/// WASM output is Rust (`cdylib`); this matches `create_wasm_cargo_toml` in `main.rs` and the
/// `WasmBackend::generate_additional_files` template, but uses the same runtime path discovery
/// as single-file Rust builds.
pub fn generate_wasm_cargo_toml(output_dir: &Path, source_dir: &Path) -> Result<()> {
    generate_wasm_cargo_toml_with_config(
        output_dir,
        source_dir,
        &crate::compiler_config::CompilerConfig::default(),
    )
}

/// Like [`generate_wasm_cargo_toml`], honoring `config.runtime_path`.
pub fn generate_wasm_cargo_toml_with_config(
    output_dir: &Path,
    source_dir: &Path,
    config: &crate::compiler_config::CompilerConfig,
) -> Result<()> {
    let lib_rel = resolve_wasm_lib_path(output_dir)?;
    let needs_runtime = wasm_output_needs_runtime(output_dir)?;
    let mut needs_getrandom_wasm_js = false;
    let runtime_line = if needs_runtime {
        let runtime_path = find_windjammer_runtime_path_with(config.runtime_path.as_deref());
        let runtime_str = path_to_toml_string(&runtime_path);
        // Start from `default-features = false` like native builds: the default set is `full`, which drags
        // in bcrypt/argon2/tokio/axum, none of which a browser program asked for.
        let mut feats = detect_runtime_features(output_dir, &runtime_path);
        feats.retain(|f| f != "wasm");
        needs_getrandom_wasm_js = feats.iter().any(|f| f == "full" || f == "crypto");
        feats.insert(0, "wasm".to_string());
        let quoted: Vec<String> = feats.iter().map(|f| format!("\"{f}\"")).collect();
        format!(
            "windjammer-runtime = {{ path = \"{}\", default-features = false, features = [{}] }}\n",
            runtime_str,
            quoted.join(", ")
        )
    } else {
        String::new()
    };
    let getrandom_section = if needs_getrandom_wasm_js { WASM_GETRANDOM_SECTION } else { "" };

    let extra_deps = detect_external_crate_deps(output_dir, source_dir);

    let smallvec_line = "smallvec = \"1.13\"\n";
    let extra_section = if extra_deps.is_empty() {
        String::new()
    } else {
        format!("{}\n", extra_deps.join("\n"))
    };

    let project_snake = infer_project_name(source_dir).replace('-', "_");
    let package_name =
        resolve_package_name_with_existing_cargo(output_dir, &format!("{project_snake}_wasm"));

    let cargo_toml = format!(
        r#"{header}
[package]
name = "{pkg}"
version = "{version}"
edition = "2021"
{marker}
# Prevent this from being treated as part of parent workspace
[workspace]

[lib]
crate-type = ["cdylib"]
path = "{lib_rel}"

[dependencies]
wasm-bindgen = "0.2"
wasm-bindgen-futures = "0.4"
serde-wasm-bindgen = "0.6"
web-sys = {{ version = "0.3", features = [
{web_sys_features}
] }}
js-sys = "0.3"
serde = {{ version = "1.0", features = ["derive"] }}
serde_json = "1.0"
console_error_panic_hook = "0.1"
{smallvec}{runtime}{extra}{getrandom_section}
[profile.release]
opt-level = "z"
lto = true
"#,
        header = super::GENERATED_HEADER_LINE,
        marker = super::generated_marker_section(),
        pkg = package_name,
        version = crate::cargo_cache::crate_version(output_dir),
        lib_rel = lib_rel,
        web_sys_features = WEB_SYS_CARGO_FEATURES,
        smallvec = smallvec_line,
        runtime = runtime_line,
        extra = extra_section,
        getrandom_section = getrandom_section,
    );

    write_if_changed(&output_dir.join("Cargo.toml"), &cargo_toml)?;
    if needs_getrandom_wasm_js {
        let cargo_dir = output_dir.join(".cargo");
        fs::create_dir_all(&cargo_dir)?;
        write_if_changed(&cargo_dir.join("config.toml"), &wasm_getrandom_config())?;
    }
    Ok(())
}

/// Reads `[package] name = "..."` from existing generated `Cargo.toml` in `output_dir`.
pub(crate) fn read_package_name_from_package_section(content: &str) -> Option<String> {
    let mut in_package = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "[package]" {
            in_package = true;
            continue;
        }
        if trimmed.starts_with('[') && trimmed != "[package]" {
            in_package = false;
        }
        if in_package && trimmed.starts_with("name") {
            let rest = trimmed.strip_prefix("name")?.trim_start();
            let rest = rest.strip_prefix('=')?.trim();
            let value = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"'))?;
            return Some(value.to_string());
        }
    }
    None
}

/// Prefer a non-placeholder name already present in `output_dir/Cargo.toml` so repeated
/// `wj build` does not reset `name` to `windjammer`. A stale `windjammer` entry is ignored
/// so `wj.toml` (via `inferred_snake`) can replace it.
pub(crate) fn resolve_package_name_with_existing_cargo(
    output_dir: &Path,
    inferred_snake: &str,
) -> String {
    let existing_cargo = output_dir.join("Cargo.toml");
    if !existing_cargo.exists() {
        return inferred_snake.to_string();
    }
    let Ok(content) = fs::read_to_string(&existing_cargo) else {
        return inferred_snake.to_string();
    };
    match read_package_name_from_package_section(&content) {
        Some(name) if name != "windjammer" => name.replace('-', "_"),
        _ => inferred_snake.to_string(),
    }
}

/// Infer the project name from `wj.toml` or `game.toml` (legacy), falling back to directory name.
/// Public so other modules (e.g. `main.rs` WASM Cargo.toml generation) can reuse this logic.
pub fn infer_project_name_from(source_dir: &Path) -> String {
    infer_project_name(source_dir)
}

/// Package name from `wj.toml` / `game.toml` only — no directory-name fallback.
///
/// Used for bin `use crate::` → `use {lib}::` rewrite. Temp/integration trees without a
/// config must keep `use crate::` (single-crate verify harnesses and type-registry
/// builds). Directory fallback would invent `tmpXXXX` crate names that do not exist.
pub fn infer_configured_package_name(source_dir: &Path) -> Option<String> {
    let config_files = ["wj.toml", "game.toml"];
    let dirs_to_check: Vec<&Path> = {
        let mut v = vec![source_dir];
        if let Some(parent) = source_dir.parent() {
            v.push(parent);
        }
        v
    };

    for dir in &dirs_to_check {
        for config_name in &config_files {
            let config_path = dir.join(config_name);
            if !config_path.exists() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&config_path) {
                if let Some(name) = extract_package_name_from_toml(&content) {
                    return Some(name);
                }
            }
        }
    }
    None
}

pub(crate) fn infer_project_name(source_dir: &Path) -> String {
    if let Some(name) = infer_configured_package_name(source_dir) {
        return name;
    }

    // Fallback: use directory name instead of hardcoding "windjammer"
    if let Some(dir_name) = source_dir.file_name().and_then(|n| n.to_str()) {
        if dir_name != "src" {
            return sanitize_package_name(&dir_name.to_lowercase().replace(' ', "-"));
        }
        // If source_dir is "src", use the parent directory name
        if let Some(parent) = source_dir.parent() {
            if let Some(parent_name) = parent.file_name().and_then(|n| n.to_str()) {
                return sanitize_package_name(&parent_name.to_lowercase().replace(' ', "-"));
            }
        }
    }

    "windjammer".to_string()
}

/// Ensure a name is a valid Cargo package name: must start with a Unicode XID
/// start character (letter or `_`) and contain only XID continue characters,
/// `-`, or `_`. Strip leading invalid chars and replace remaining invalid chars
/// with `_`. Falls back to "windjammer" if nothing remains.
fn sanitize_package_name(name: &str) -> String {
    let stripped: String = name
        .chars()
        .skip_while(|c| !c.is_alphabetic() && *c != '_')
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if stripped.is_empty() {
        "windjammer".to_string()
    } else {
        stripped
    }
}

/// Extract `name = "..."` from a TOML file.
/// Supports both `[package]\nname = "..."` (wj.toml) and flat `name = "..."` (game.toml).
fn extract_package_name_from_toml(content: &str) -> Option<String> {
    let mut in_package = false;
    let mut found_any_section = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            found_any_section = true;
            in_package = trimmed == "[package]";
            continue;
        }
        if trimmed.starts_with("name") {
            // Accept if we're in [package] section, or if there are no sections at all (flat format)
            if in_package || !found_any_section {
                return trimmed
                    .split('"')
                    .nth(1)
                    .map(|s| s.to_lowercase().replace(' ', "-"));
            }
        }
    }
    None
}

/// Which default dependencies the generated Rust under `output_dir` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DefaultDepsUsed {
    pub runtime: bool,
    pub smallvec: bool,
    pub serde: bool,
}

/// Scan the generated `.rs` files (recursively, skipping `target/`) for the crates the code names. A name that appears
/// anywhere (paths, `use`, derives, macros) counts: a false positive only costs a dependency build, never correctness.
pub(crate) fn names_default_deps(output_dir: &Path) -> DefaultDepsUsed {
    let mut used = DefaultDepsUsed { runtime: false, smallvec: false, serde: false };
    scan_rs(output_dir, 0, &mut used);
    used
}

fn scan_rs(dir: &Path, depth: usize, used: &mut DefaultDepsUsed) {
    if depth > 16 || (used.runtime && used.smallvec && used.serde) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target" || n == ".git") {
                continue;
            }
            scan_rs(&p, depth + 1, used);
        } else if p.extension().is_some_and(|x| x == "rs") {
            if let Ok(text) = std::fs::read_to_string(&p) {
                used.runtime |= text.contains("windjammer_runtime");
                used.smallvec |= text.contains("smallvec") || text.contains("SmallVec");
                used.serde |= text.contains("serde") || text.contains("Serialize") || text.contains("Deserialize");
            }
        }
    }
}

#[cfg(test)]
mod lean_manifest_tests {
    use super::*;

    #[test]
    fn only_named_default_dependencies_are_used() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        assert_eq!(names_default_deps(t.path()), DefaultDepsUsed { runtime: false, smallvec: false, serde: false });
        std::fs::create_dir_all(t.path().join("m")).unwrap();
        std::fs::write(t.path().join("m/a.rs"), "use windjammer_runtime::io;\n#[derive(serde::Serialize)] struct S;\n").unwrap();
        assert_eq!(names_default_deps(t.path()), DefaultDepsUsed { runtime: true, smallvec: false, serde: true });
        std::fs::create_dir_all(t.path().join("target")).unwrap();
        std::fs::write(t.path().join("target/x.rs"), "use smallvec::SmallVec;\n").unwrap();
        assert!(!names_default_deps(t.path()).smallvec, "target/ is build output, not generated code");
    }
}
