//! Compiling the project under test, FFI wiring, and generating the Rust test harness crate.

use crate::{build_project, build_project_ext, CompilationTarget};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use super::options::TestRunOptions;
use super::test_discovery::DiscoveredFile;
use super::test_harness::{mark_tests, render_harness_lib_rs};
use super::util::copy_dir_recursive;

/// `(lib crate name, cargo package name, library path, metadata dir)` of the project library.
type LibraryDependency = (String, String, PathBuf, PathBuf);

/// Windjammer test sources use `use crate::module::...` (same as in-crate unit tests).
/// When the harness compiles tests into a separate `windjammer-tests` crate, rewrite those
/// paths to the library under test (e.g. `foobar_api::domain::...`).
pub fn rewrite_test_crate_imports(rust_code: &str, lib_crate_name: &str, test_modules: &[String]) -> String {
    let mut out = rust_code.to_string();
    // `pub use crate::` must be rewritten before bare `use crate::`.
    out = out.replace("pub use crate::", &format!("pub use {}::", lib_crate_name));
    out = out.replace("use crate::", &format!("use {}::", lib_crate_name));
    rewrite_crate_qualified_paths(&out, lib_crate_name, test_modules)
}

/// `crate::module::Type { .. }` and `-> crate::module::Type` in a test body name the library under test, like the
/// `use` lines do. A path into one of the test crate's own modules (`crate::model_test::helper`) stays.
fn rewrite_crate_qualified_paths(code: &str, lib_crate_name: &str, test_modules: &[String]) -> String {
    const PATH: &str = "crate::";
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(at) = rest.find(PATH) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let standalone = !before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':');
        let segment: String = tail[PATH.len()..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if standalone && !segment.is_empty() && !test_modules.contains(&segment) {
            out.push_str(lib_crate_name);
            out.push_str("::");
        } else {
            out.push_str(PATH);
        }
        rest = &tail[PATH.len()..];
    }
    out.push_str(rest);
    out
}

/// True when `dir` contains at least one `.wj` source file (recursively).
fn directory_has_wj_sources(dir: &Path) -> bool {
    use std::fs;
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if directory_has_wj_sources(&path) {
                return true;
            }
        } else if path.extension().is_some_and(|e| e == "wj") {
            return true;
        }
    }
    false
}

/// Read `[lib] name` from a Cargo.toml file, if present.
fn read_cargo_lib_name(cargo_toml_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(cargo_toml_path).ok()?;
    let lib_start = content.find("[lib]")?;
    let name_start = content[lib_start..].find("name = \"")? + lib_start + "name = \"".len();
    let name_end = content[name_start..].find('"')?;
    Some(content[name_start..name_start + name_end].to_string())
}

/// Read `[package] name` from a Cargo.toml file, if present.
fn read_cargo_package_name(cargo_toml_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(cargo_toml_path).ok()?;
    let pkg_start = content.find("[package]")?;
    let name_start = content[pkg_start..].find("name = \"")? + pkg_start + "name = \"".len();
    let name_end = content[name_start..].find('"')?;
    Some(content[name_start..name_start + name_end].to_string())
}

fn resolve_dependency_path(project_root: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    project_root
        .join(p)
        .canonicalize()
        .unwrap_or_else(|_| project_root.join(p))
}

/// Use a pre-built outbound tree (e.g. `build/`) as the library under test.
/// Detect `[lib] path = "build/lib.rs"` dogfood layout and reuse a pre-built tree.
///
/// Returns `(crate_name, package_name, cargo_dep_path, metadata_dir)`.
/// For dogfood, Cargo depends on the project root while signatures load from `build/`.
fn resolve_prebuilt_library(
    build_dir: &Path,
    project_root: &Path,
) -> Result<Option<LibraryDependency>> {
    use colored::*;

    let build_dir = if build_dir.is_absolute() {
        build_dir.to_path_buf()
    } else {
        project_root.join(build_dir)
    };

    let lib_rs = build_dir.join("lib.rs");
    if !lib_rs.exists() {
        anyhow::bail!(
            "--use-build-dir {} has no lib.rs — run `wj build --library --module-file -o {}` first",
            build_dir.display(),
            build_dir.display()
        );
    }

    let build_cargo = build_dir.join("Cargo.toml");
    let project_cargo = project_root.join("Cargo.toml");

    // Dogfood layout: project root Cargo.toml is source of truth for crate identity;
    // [lib].path often points at `build/lib.rs`.
    let lib_name = read_cargo_lib_name(&project_cargo)
        .or_else(|| read_cargo_lib_name(&build_cargo))
        .or_else(|| {
            project_root
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.replace('-', "_"))
        })
        .unwrap_or_else(|| "lib".to_string());

    let package_name = read_cargo_package_name(&project_cargo)
        .or_else(|| read_cargo_package_name(&build_cargo))
        .unwrap_or_else(|| lib_name.replace('_', "-"));

    // When the project manifest owns the crate, depend from project root so `path = "build/lib.rs"` works.
    let cargo_dep_path = if project_cargo.exists() && read_cargo_lib_name(&project_cargo).is_some()
    {
        project_root.to_path_buf()
    } else {
        build_dir.clone()
    };

    // Signatures / `emitted_rust_ref_params` live next to generated `lib.rs`.
    let metadata_dir = build_dir.clone();

    println!(
        "   {} Using pre-built library at {} (lib: {}, dep path: {}, metadata: {})",
        "→".bright_blue().bold(),
        build_dir.display(),
        lib_name,
        cargo_dep_path.display(),
        metadata_dir.display()
    );

    Ok(Some((lib_name, package_name, cargo_dep_path, metadata_dir)))
}

/// Merge `[dependencies]` from the project root Cargo.toml into generated library Cargo.toml.
fn merge_project_cargo_dependencies(project_root: &Path, cargo_toml: &mut String) -> Result<()> {
    let project_cargo = project_root.join("Cargo.toml");
    if !project_cargo.exists() {
        return Ok(());
    }

    let content = std::fs::read_to_string(&project_cargo)?;
    let parsed: toml::Value = toml::from_str(&content)?;
    let Some(deps) = parsed.get("dependencies").and_then(|v| v.as_table()) else {
        return Ok(());
    };

    for (dep_name, dep_spec) in deps {
        if dep_name == "windjammer-runtime" {
            continue;
        }

        // Remove any existing line/table for this dependency.
        remove_dependency_entry(cargo_toml, dep_name);

        let dep_line = format_dependency_line(dep_name, dep_spec, project_root);
        insert_dependency_line(cargo_toml, &dep_line);
    }

    Ok(())
}

fn remove_dependency_entry(cargo_toml: &mut String, dep_name: &str) {
    let prefix = format!("{} =", dep_name);
    let mut out = String::new();
    let mut skip_multiline = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if skip_multiline {
            if trimmed.ends_with('}') {
                skip_multiline = false;
            }
            continue;
        }
        if trimmed.starts_with(&prefix) {
            if trimmed.contains('{') && !trimmed.contains('}') {
                skip_multiline = true;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    *cargo_toml = out;
}

fn format_dependency_line(dep_name: &str, dep_spec: &toml::Value, project_root: &Path) -> String {
    if let Some(version) = dep_spec.as_str() {
        return format!("{} = \"{}\"", dep_name, version);
    }
    if let Some(table) = dep_spec.as_table() {
        let mut parts = Vec::new();
        if let Some(version) = table.get("version").and_then(|v| v.as_str()) {
            parts.push(format!("version = \"{}\"", version));
        }
        if let Some(path) = table.get("path").and_then(|v| v.as_str()) {
            let abs_path = resolve_dependency_path(project_root, path);
            parts.push(format!("path = \"{}\"", path_to_toml_string(&abs_path)));
        }
        if let Some(git) = table.get("git").and_then(|v| v.as_str()) {
            parts.push(format!("git = \"{}\"", git));
        }
        if let Some(branch) = table.get("branch").and_then(|v| v.as_str()) {
            parts.push(format!("branch = \"{}\"", branch));
        }
        if let Some(default_features) = table.get("default-features") {
            parts.push(format!("default-features = {}", default_features));
        }
        if let Some(features) = table.get("features") {
            if let Some(arr) = features.as_array() {
                let feature_list: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| format!("\"{}\"", s))
                    .collect();
                if !feature_list.is_empty() {
                    parts.push(format!("features = [{}]", feature_list.join(", ")));
                }
            } else if let Ok(features_str) = toml::to_string(features) {
                parts.push(format!("features = {}", features_str.trim()));
            }
        }
        if parts.is_empty() {
            return String::new();
        }
        return format!("{} = {{ {} }}", dep_name, parts.join(", "));
    }
    String::new()
}

fn insert_dependency_line(cargo_toml: &mut String, dep_line: &str) {
    if dep_line.is_empty() {
        return;
    }
    if let Some(deps_pos) = cargo_toml.find("[dependencies]") {
        let after = deps_pos + "[dependencies]".len();
        if let Some(next_section) = cargo_toml[after..].find("\n[") {
            cargo_toml.insert_str(after + next_section, &format!("\n{}", dep_line));
        } else {
            cargo_toml.push_str(&format!("\n{}\n", dep_line));
        }
    } else if let Some(lib_pos) = cargo_toml.find("[lib]") {
        cargo_toml.insert_str(lib_pos, &format!("[dependencies]\n{}\n\n", dep_line));
    }
}

fn project_cargo_has_dep(dep_name: &str, project_root: &Path) -> bool {
    let project_cargo = project_root.join("Cargo.toml");
    let Ok(content) = std::fs::read_to_string(&project_cargo) else {
        return false;
    };
    content.contains(&format!("{} =", dep_name))
}

/// Read `windjammer-runtime = { path = "..." }` from a generated library `Cargo.toml`.
fn windjammer_runtime_path_from_cargo_toml(cargo_toml: &Path) -> Option<PathBuf> {
    let content = std::fs::read_to_string(cargo_toml).ok()?;
    let key = "windjammer-runtime";
    let start = content.find(key)?;
    let after = &content[start + key.len()..];
    let path_key = "path = \"";
    let path_start = after.find(path_key)? + path_key.len();
    let path_end = after[path_start..].find('"')? + path_start;
    let raw = &after[path_start..path_end];
    let cargo_dir = cargo_toml.parent()?;
    let resolved = PathBuf::from(raw);
    if resolved.is_absolute() {
        Some(resolved)
    } else {
        Some(cargo_dir.join(resolved))
    }
}

/// Library name from the config, else inferred from the project directory.
fn library_name(config: Option<&crate::config::WjConfig>, project_root: &Path) -> String {
    config
        .and_then(|c| {
            if !c.package.name.is_empty() {
                Some(c.package.name.clone())
            } else {
                c.project.as_ref().map(|p| p.name.clone())
            }
        })
        .or_else(|| {
            project_root
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.replace('-', "_"))
        })
        .unwrap_or_else(|| "lib".to_string())
}

/// The library output directory, emptied first to avoid stale files.
fn fresh_library_output_dir(project_root: &Path, test_output_dir: &Path, opts: &TestRunOptions) -> Result<PathBuf> {
    use std::fs;
    let lib_output_dir = opts
        .output
        .as_ref()
        .map(|p| {
            if p.is_absolute() {
                p.clone()
            } else {
                project_root.join(p)
            }
        })
        .unwrap_or_else(|| test_output_dir.join("lib"));
    if lib_output_dir.exists() {
        fs::remove_dir_all(&lib_output_dir)?;
    }
    fs::create_dir_all(&lib_output_dir)?;
    Ok(lib_output_dir)
}

/// Detect and compile the library being tested (if it exists)
/// Returns `(crate_name, package_name, cargo_dep_path, metadata_dir)`, or None
fn detect_and_compile_library(
    project_root: &Path,
    test_output_dir: &Path,
    opts: &TestRunOptions,
) -> Result<Option<(String, String, PathBuf, PathBuf)>> {
    use std::fs;

    // Look for wj.toml or windjammer.toml
    let config_path = if project_root.join("wj.toml").exists() {
        Some(project_root.join("wj.toml"))
    } else if project_root.join("windjammer.toml").exists() {
        Some(project_root.join("windjammer.toml"))
    } else {
        None
    };

    let config = if let Some(path) = config_path {
        match fs::read_to_string(&path) {
            Ok(content) => toml::from_str::<crate::config::WjConfig>(&content).ok(),
            Err(_) => None,
        }
    } else {
        None
    };

    if let Some(ref build_dir) = opts.use_build_dir {
        return resolve_prebuilt_library(build_dir, project_root);
    }

    // Check if there's a library to compile
    let src_dir = project_root.join("src");
    if !src_dir.exists() || !src_dir.is_dir() {
        return Ok(None); // No library to compile
    }

    // Rust-only `src/` (e.g. windjammer compiler) is not a Windjammer library project.
    if !directory_has_wj_sources(&src_dir) {
        return Ok(None);
    }

    let lib_name = library_name(config.as_ref(), project_root);

    let lib_output_dir = fresh_library_output_dir(project_root, test_output_dir, opts)?;

    // Compile the library
    use colored::*;
    println!(
        "   {} Compiling library: {}",
        "→".bright_blue().bold(),
        lib_name
    );

    // Prefer mod.wj entry (excludes main.wj binary) when present — matches `wj build src/mod.wj`.
    // Never point at a missing mod.wj (e.g. `--module-file` on a flat lib.wj package).
    let build_entry = if src_dir.join("mod.wj").exists() {
        src_dir.join("mod.wj")
    } else {
        src_dir.clone()
    };

    let build_config = crate::compiler_config::CompilerConfig::from_env()
        .with_skip_cargo_toml_generation(opts.no_generate_cargo_toml);
    match crate::build_project_with_config(
        &build_entry,
        &lib_output_dir,
        CompilationTarget::Rust,
        true,
        opts.library,
        &[],
        &build_config,
    ) {
        Ok(_) => {
            crate::build_utils::apply_library_build_post_steps(
                &build_entry,
                &lib_output_dir,
                opts.library,
                opts.module_file,
            )
            .context("library post-build steps failed")?;

            // Generate lib.rs when module-file layout did not already produce one.
            if !lib_output_dir.join("lib.rs").exists() {
                if let Err(e) = generate_lib_rs_for_library(&lib_output_dir) {
                    eprintln!("WARNING: Failed to generate lib.rs: {}", e);
                }
            }

            if let Err(e) = copy_ffi_files_to_test_library(project_root, &lib_output_dir) {
                eprintln!("WARNING: Failed to copy FFI files: {}", e);
            }

            let project_cargo_toml = project_root.join("Cargo.toml");
            let test_lib_name = read_cargo_lib_name(&project_cargo_toml)
                .unwrap_or_else(|| lib_name.replace('-', "_"));
            let test_lib_package_name = read_cargo_package_name(&project_cargo_toml)
                .unwrap_or_else(|| lib_name.replace('_', "-"));

            let cargo_toml_path = lib_output_dir.join("Cargo.toml");

            println!(
                "   {} Reading Cargo.toml from: {}",
                "→".blue().bold(),
                cargo_toml_path.display()
            );

            match fs::read_to_string(&cargo_toml_path) {
                Ok(mut cargo_toml) => {
                    // Replace [package] name with unique test library name
                    if let Some(pkg_start) = cargo_toml.find("[package]") {
                        if let Some(name_start) = cargo_toml[pkg_start..].find("name = \"") {
                            let abs_name_start = pkg_start + name_start + "name = \"".len();
                            if let Some(name_end) = cargo_toml[abs_name_start..].find('"') {
                                let abs_name_end = abs_name_start + name_end;
                                cargo_toml.replace_range(
                                    abs_name_start..abs_name_end,
                                    &test_lib_package_name,
                                );
                            }
                        }
                    }

                    // Replace [lib] name with unique test library name
                    if let Some(lib_start) = cargo_toml.find("[lib]") {
                        if let Some(name_start) = cargo_toml[lib_start..].find("name = \"") {
                            let abs_name_start = lib_start + name_start + "name = \"".len();
                            if let Some(name_end) = cargo_toml[abs_name_start..].find('"') {
                                let abs_name_end = abs_name_start + name_end;
                                cargo_toml
                                    .replace_range(abs_name_start..abs_name_end, &test_lib_name);
                            }
                        }
                    }

                    // Remove self-referential dependency (library importing itself)
                    let self_dep_pattern = format!("{} = {{", lib_name);
                    if let Some(start) = cargo_toml.find(&self_dep_pattern) {
                        // Find the end of this dependency line
                        if let Some(end) = cargo_toml[start..].find('\n') {
                            let line_end = start + end + 1;
                            cargo_toml.replace_range(start..line_end, "");
                        }
                    }

                    // Add user dependencies from wj.toml (replace wildcards with proper specs)
                    if let Some(cfg) = &config {
                        let mut deps_section = String::new();
                        for (dep_name, dep_spec) in &cfg.dependencies {
                            // If dependency exists with wildcard version, replace it
                            let wildcard_pattern = format!("{} = \"*\"", dep_name);
                            if cargo_toml.contains(&wildcard_pattern) {
                                // Remove the wildcard line
                                cargo_toml =
                                    cargo_toml.replace(&format!("{}\n", wildcard_pattern), "");
                            }
                            // If dependency already exists with a proper spec, skip it
                            else if cargo_toml.contains(&format!("{} =", dep_name)) {
                                continue;
                            }

                            use crate::config::DependencySpec;
                            match dep_spec {
                                DependencySpec::Simple(version) => {
                                    deps_section
                                        .push_str(&format!("{} = \"{}\"\n", dep_name, version));
                                }
                                DependencySpec::Detailed {
                                    version,
                                    features,
                                    path,
                                    git,
                                    branch,
                                    package,
                                    registry: _,
                                    rev,
                                } => {
                                    deps_section.push_str(&format!("{} = {{ ", dep_name));
                                    if let Some(v) = version {
                                        deps_section.push_str(&format!("version = \"{}\", ", v));
                                    }
                                    if let Some(p) = path {
                                        // Make path relative to project root
                                        let abs_path = project_root.join(p);
                                        deps_section.push_str(&format!(
                                            "path = \"{}\", ",
                                            path_to_toml_string(&abs_path)
                                        ));
                                    }
                                    // Default desktop only when no features and project Cargo does not already specify this dep.
                                    if dep_name == "windjammer-ui"
                                        && !features.is_some()
                                        && !opts.use_project_cargo
                                        && !project_cargo_has_dep("windjammer-ui", project_root)
                                    {
                                        deps_section.push_str("features = [\"desktop\"], ");
                                    }
                                    if let Some(g) = git {
                                        deps_section.push_str(&format!("git = \"{}\", ", g));
                                    }
                                    if let Some(b) = branch {
                                        deps_section.push_str(&format!("branch = \"{}\", ", b));
                                    }
                                    if let Some(r) = rev {
                                        deps_section.push_str(&format!("rev = \"{}\", ", r));
                                    }
                                    if let Some(pkg) = package {
                                        deps_section.push_str(&format!("package = \"{}\", ", pkg));
                                    }
                                    if let Some(f) = features {
                                        deps_section.push_str(&format!("features = {:?}, ", f));
                                    }
                                    // Remove trailing comma and space
                                    if deps_section.ends_with(", ") {
                                        deps_section.truncate(deps_section.len() - 2);
                                    }
                                    deps_section.push_str(" }\n");
                                }
                            }
                        }

                        // Insert dependencies before [lib] section
                        if !deps_section.is_empty() {
                            if let Some(lib_pos) = cargo_toml.find("[lib]") {
                                cargo_toml.insert_str(lib_pos, &deps_section);
                            }
                        }
                    }

                    if opts.use_project_cargo {
                        merge_project_cargo_dependencies(project_root, &mut cargo_toml)?;
                    }

                    if let Err(e) = fs::write(&cargo_toml_path, &cargo_toml) {
                        eprintln!("WARNING: Failed to write Cargo.toml: {}", e);
                    } else {
                        println!(
                            "   {} Updated library Cargo.toml (package: {}, lib: {})",
                            "✓".green().bold(),
                            test_lib_package_name,
                            test_lib_name
                        );
                    }
                }
                Err(e) => {
                    eprintln!("WARNING: Failed to read Cargo.toml: {}", e);
                }
            }

            let cargo_toml_path = lib_output_dir.join("Cargo.toml");
            if !cargo_toml_path.exists() {
                eprintln!(
                    "WARNING: Library compile produced no Cargo.toml at {} — skipping library dependency",
                    cargo_toml_path.display()
                );
                return Ok(None);
            }

            println!("   {} Library compiled successfully", "✓".green().bold());
            Ok(Some((
                test_lib_name,
                test_lib_package_name,
                lib_output_dir.clone(),
                lib_output_dir,
            )))
        }
        Err(e) => {
            println!("   {} Library compilation failed: {}", "✗".red().bold(), e);
            // The tests import the library: running them without it only reports unrelated "unresolved import"
            // errors from rustc and hides this cause, so the run stops here with the library's own diagnostic.
            Err(anyhow::anyhow!("library compilation failed: {e}"))
        }
    }
}

/// Generate lib.rs entry point for a compiled library
/// This creates a proper Rust library crate structure that tests can import from
fn generate_lib_rs_for_library(lib_output_dir: &Path) -> Result<()> {
    use std::collections::HashSet;
    use std::fs;

    // Find all modules (directories with mod.rs AND top-level .rs files)
    let mut dir_modules = HashSet::new();
    let mut file_modules = Vec::new();

    for entry in fs::read_dir(lib_output_dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_dir() {
            // Directory modules (must have mod.rs)
            if let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) {
                if path.join("mod.rs").exists() {
                    dir_modules.insert(dir_name.to_string());
                }
            }
        } else if path.is_file() {
            // Top-level .rs files (but not lib.rs or Cargo.toml)
            if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
                if file_name.ends_with(".rs") && file_name != "lib.rs" {
                    // Extract module name (remove .rs extension)
                    let module_name = file_name.trim_end_matches(".rs");
                    file_modules.push(module_name.to_string());
                }
            }
        }
    }

    // TDD FIX: When both window.rs and window/mod.rs exist, prefer directory module
    // This prevents E0761: file for module `window` found at both locations
    // Directory modules take precedence (standard Rust convention)
    let mut modules: Vec<String> = dir_modules.iter().cloned().collect();

    // Add file modules that don't conflict with directory modules
    for file_module in file_modules {
        if !dir_modules.contains(&file_module) {
            modules.push(file_module);
        }
    }

    if modules.is_empty() {
        return Ok(()); // No modules to export
    }

    // TDD FIX: Filter out "lib" module to prevent E0761 conflict
    // "lib" is a reserved name for the library itself, not a module to import
    // This prevents: error[E0761]: file for module `lib` found at both "lib.rs" and "lib/mod.rs"
    // Also exclude "mod" — `pub mod mod;` is invalid (keyword); mod.rs is the barrel, not a child module
    // `main` is the binary entry — not part of the library surface under test.
    modules.retain(|m| m != "lib" && m != "mod" && m != "main");

    if modules.is_empty() {
        return Ok(()); // No modules to export after filtering
    }

    modules.sort();

    // Generate lib.rs content
    let mut lib_rs = String::from("// Auto-generated library entry point\n\n");

    // Declare all modules
    for module in &modules {
        lib_rs.push_str(&format!("pub mod {};\n", module));
    }

    lib_rs.push_str("\n// Re-export for convenience\n");
    for module in &modules {
        lib_rs.push_str(&format!("pub use {}::*;\n", module));
    }

    // Write lib.rs
    fs::write(lib_output_dir.join("lib.rs"), lib_rs)?;

    Ok(())
}

/// TDD FIX: Copy FFI files from project src/ffi to test library output
/// THE WINDJAMMER WAY: Dynamic, robust FFI integration for tests
///
/// This function:
/// 1. Checks if project has src/ffi directory
/// 2. Recursively copies all .rs files
/// 3. Copies shader files (.wgsl) if they exist
/// 4. Updates lib.rs to include pub mod ffi
/// 5. Returns Ok even if no FFI files exist (optional feature)
fn copy_ffi_files_to_test_library(project_root: &Path, lib_output_dir: &Path) -> Result<()> {
    use colored::*;
    use std::fs;

    // TDD FIX: Check for FFI directory in multiple locations
    // THE WINDJAMMER WAY: Support both src/ffi (library) and ffi/ (game engine) layouts
    // 1. Check ffi/ at project root (game engine layout)
    // 2. Check src/ffi/ (library layout)
    let ffi_locations = [
        project_root.join("ffi"),
        project_root.join("src").join("ffi"),
    ];

    let src_ffi_dir = ffi_locations
        .iter()
        .find(|path| path.exists() && path.is_dir())
        .cloned();

    let src_ffi_dir = match src_ffi_dir {
        Some(dir) => dir,
        None => {
            // No FFI directory - this is fine, not all projects need FFI
            return Ok(());
        }
    };

    println!(
        "   {} Copying FFI files from {}",
        "→".bright_blue().bold(),
        src_ffi_dir.display()
    );

    // Create ffi directory in lib output
    let dest_ffi_dir = lib_output_dir.join("ffi");
    fs::create_dir_all(&dest_ffi_dir)?;

    // Recursively copy all .rs files from src/ffi
    copy_ffi_files_recursive(&src_ffi_dir, &dest_ffi_dir)?;

    // Update lib.rs to include ffi module
    let lib_rs_path = lib_output_dir.join("lib.rs");
    if lib_rs_path.exists() {
        let mut lib_rs_content = fs::read_to_string(&lib_rs_path)?;

        // Check if ffi module is already declared
        if !lib_rs_content.contains("pub mod ffi") {
            // Insert ffi module declaration after other module declarations
            // but before re-exports
            if let Some(reexport_pos) = lib_rs_content.find("// Re-export for convenience") {
                lib_rs_content
                    .insert_str(reexport_pos, "pub mod ffi; // FFI Rust implementations\n\n");
            } else {
                // No re-export comment found, append at end
                lib_rs_content.push_str("\npub mod ffi; // FFI Rust implementations\n");
            }

            fs::write(&lib_rs_path, lib_rs_content)?;
            println!(
                "   {} Updated lib.rs to include FFI module",
                "✓".green().bold()
            );
        }
    }

    // TDD FIX: Copy FFI dependencies from project Cargo.toml to test library Cargo.toml
    // This ensures that FFI code that uses external crates (like wgpu) can compile
    copy_ffi_dependencies_to_test_library(project_root, lib_output_dir)?;

    println!("   {} FFI files copied successfully", "✓".green().bold());

    Ok(())
}

/// TDD FIX: Copy FFI dependencies from project Cargo.toml to test library Cargo.toml
/// THE WINDJAMMER WAY: Dynamic, robust dependency management for FFI
fn copy_ffi_dependencies_to_test_library(project_root: &Path, lib_output_dir: &Path) -> Result<()> {
    use colored::*;
    use std::fs;

    // Read project's Cargo.toml
    let project_cargo_toml = project_root.join("Cargo.toml");
    if !project_cargo_toml.exists() {
        // No Cargo.toml - no FFI dependencies to copy
        return Ok(());
    }

    let cargo_toml_content = fs::read_to_string(&project_cargo_toml)?;
    let cargo_toml: toml::Value = toml::from_str(&cargo_toml_content)?;

    // Extract dependencies
    let mut ffi_deps = Vec::new();
    if let Some(deps) = cargo_toml.get("dependencies").and_then(|v| v.as_table()) {
        for (dep_name, dep_spec) in deps {
            // Skip windjammer-runtime (already added by test framework)
            // Skip dependencies that are paths to local crates
            if dep_name == "windjammer-runtime" {
                continue;
            }

            // Add all other dependencies (these are typically external crates needed by FFI)
            ffi_deps.push((dep_name.clone(), dep_spec.clone()));
        }
    }

    if ffi_deps.is_empty() {
        // No FFI dependencies to copy
        return Ok(());
    }

    println!(
        "   {} Copying {} FFI dependencies to test library",
        "→".bright_blue().bold(),
        ffi_deps.len()
    );

    // Read test library's Cargo.toml
    let test_cargo_toml_path = lib_output_dir.join("Cargo.toml");
    let mut test_cargo_toml_content = fs::read_to_string(&test_cargo_toml_path)?;

    // Add FFI dependencies to the [dependencies] section
    for (dep_name, dep_spec) in ffi_deps {
        // Skip if dependency already exists
        if test_cargo_toml_content.contains(&format!("{} =", dep_name)) {
            continue;
        }

        // Format dependency spec as TOML
        let dep_line = if let Some(version_str) = dep_spec.as_str() {
            // Simple version string: dep = "1.0"
            format!("{} = \"{}\"", dep_name, version_str)
        } else if let Some(table) = dep_spec.as_table() {
            // Complex dependency with features, etc.
            let mut parts = Vec::new();
            if let Some(version) = table.get("version").and_then(|v| v.as_str()) {
                parts.push(format!("version = \"{}\"", version));
            }
            if let Some(features) = table.get("features") {
                // Handle features array more carefully
                if let Ok(features_str) = toml::to_string(features) {
                    parts.push(format!("features = {}", features_str.trim()));
                } else if let Some(arr) = features.as_array() {
                    // Manual array formatting as fallback
                    let feature_list: Vec<String> = arr
                        .iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| format!("\"{}\"", s))
                        .collect();
                    parts.push(format!("features = [{}]", feature_list.join(", ")));
                }
            }
            if let Some(path) = table.get("path").and_then(|v| v.as_str()) {
                // Make path absolute for test library
                let abs_path = project_root.join(path);
                parts.push(format!("path = \"{}\"", path_to_toml_string(&abs_path)));
            }
            if parts.is_empty() {
                // No useful parts extracted, skip this dependency
                continue;
            }
            format!("{} = {{ {} }}", dep_name, parts.join(", "))
        } else {
            continue;
        };

        // Find [dependencies] section and add the dependency
        if let Some(deps_pos) = test_cargo_toml_content.find("[dependencies]") {
            // Find the end of the [dependencies] section (next [section] or EOF)
            let after_deps = &test_cargo_toml_content[deps_pos + "[dependencies]".len()..];
            if let Some(next_section_pos) = after_deps.find("\n[") {
                // Insert before next section
                let insert_pos = deps_pos + "[dependencies]".len() + next_section_pos;
                test_cargo_toml_content.insert_str(insert_pos, &format!("\n{}", dep_line));
            } else {
                // Append at end of file
                test_cargo_toml_content.push_str(&format!("\n{}\n", dep_line));
            }
        }
    }

    // Write updated Cargo.toml
    fs::write(&test_cargo_toml_path, test_cargo_toml_content)?;

    println!(
        "   {} FFI dependencies added to test library Cargo.toml",
        "✓".green().bold()
    );

    Ok(())
}

/// Recursively copy .rs and .wgsl files from source to destination
fn copy_ffi_files_recursive(src: &Path, dest: &Path) -> Result<()> {
    use std::fs;

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let file_name = match path.file_name() {
            Some(name) => name,
            None => continue,
        };

        if path.is_dir() {
            // Recursively copy subdirectories (e.g., shaders/)
            let dest_subdir = dest.join(file_name);
            fs::create_dir_all(&dest_subdir)?;
            copy_ffi_files_recursive(&path, &dest_subdir)?;
        } else if path.is_file() {
            // Copy .rs files and .wgsl shader files
            if let Some(file_name_str) = file_name.to_str() {
                if file_name_str.ends_with(".rs") || file_name_str.ends_with(".wgsl") {
                    let dest_file = dest.join(file_name);
                    fs::copy(&path, &dest_file)?;
                }
            }
        }
    }

    Ok(())
}

/// Convert a path to TOML-safe format (forward slashes, no Windows \\?\ prefix)
/// Windows canonicalize() adds \\?\ prefix; backslashes cause TOML parse errors
pub fn path_to_toml_string(path: &Path) -> String {
    let s = path.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.replace('\\', "/")
}

/// Compile one discovered file into `output_dir/<module_name>.rs`.
///
/// A file whose module name equals its stem compiles in place. A file renamed to avoid a stem
/// collision compiles into a private scratch directory and its output is moved to the
/// collision-free name, so two `util_test.wj` files never overwrite each other.
fn compile_test_module(
    file: &DiscoveredFile,
    output_dir: &Path,
    library_dependency: Option<&LibraryDependency>,
) -> Result<PathBuf> {
    let stem = file.path.file_stem().unwrap().to_string_lossy().to_string();
    let build_dir = if stem == file.module_name {
        output_dir.to_path_buf()
    } else {
        output_dir.join(".wj-scratch").join(&file.module_name)
    };
    if let Some((lib_crate_name, _, _, meta_dir)) = library_dependency {
        let meta = [(lib_crate_name.as_str(), meta_dir.as_path())];
        build_project_ext(&file.path, &build_dir, CompilationTarget::Rust, false, false, &meta)?;
    } else {
        build_project(&file.path, &build_dir, CompilationTarget::Rust, false)?;
    }
    let produced = locate_compiled_test(&build_dir, &stem);
    let target = output_dir.join(format!("{}.rs", file.module_name));
    if produced != target {
        std::fs::rename(&produced, &target)
            .with_context(|| format!("moving {} to {}", produced.display(), target.display()))?;
    }
    Ok(target)
}

/// The project modules a test file's build compiled beside it: the module graph the build itself walks
/// ([`crate::module_system::sources::build_inputs`]), minus the test file. A test built in place shares the harness
/// directory with them; a renamed test builds in a scratch directory, so its graph is not in the harness.
fn reached_project_modules(file: &DiscoveredFile, output_dir: &Path) -> Result<Vec<String>> {
    let stem = file.path.file_stem().unwrap().to_string_lossy().to_string();
    if stem != file.module_name {
        return Ok(Vec::new());
    }
    let mut modules = Vec::new();
    for dep in crate::module_system::sources::build_inputs(&file.path)? {
        if dep == file.path {
            continue;
        }
        let Some(name) = graph_module_name(&dep) else { continue };
        if output_dir.join(format!("{name}.rs")).is_file() || output_dir.join(&name).join("mod.rs").is_file() {
            modules.push(name);
        }
    }
    Ok(modules)
}

/// Rust module name of a source file in the build graph: `a.wj` → `a`, `a/mod.wj` → `a`.
fn graph_module_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    if stem == "mod" {
        return path.parent()?.file_name()?.to_str().map(str::to_string);
    }
    Some(stem.to_string())
}

/// Where the build wrote `<stem>.rs`: next to the output root for a top-level file, under the file's
/// relative directory (`sub/<stem>.rs`) for a test in a sub-directory of the source root.
fn locate_compiled_test(build_dir: &Path, stem: &str) -> PathBuf {
    let flat = build_dir.join(format!("{stem}.rs"));
    if flat.exists() {
        return flat;
    }
    let name = format!("{stem}.rs");
    let mut stack = vec![build_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != ".wj-scratch") {
                    stack.push(p);
                }
            } else if p.file_name().is_some_and(|n| *n == *name) {
                return p;
            }
        }
    }
    flat
}

/// Does the Rust `code` name the crate `name` by a path (`probe::open(..)`, `::probe::Device`), not as part of a longer
/// identifier (`my_probe::..`)?
fn names_crate_path(code: &str, name: &str) -> bool {
    let needle = format!("{name}::");
    code.match_indices(&needle).any(|(i, _)| !code[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// Crates named by the generated test modules (`use serde::..`, `use wj_regex::..`, or a path call such as
/// `probe_testing::open_fake(..)`) that the harness `Cargo.toml` does not declare: `serde` gets the derive feature;
/// other crates come from the project's `[dev-dependencies]`, then the library's dependencies, then the project's
/// `[dependencies]` (a project with no library, whose tests call its Rust crates directly).
fn test_crate_import_dependency_lines(
    output_dir: &Path,
    module_names: &[String],
    lib_dir: Option<&Path>,
    lib_crate: Option<&str>,
    project_root: Option<&Path>,
) -> Vec<String> {
    let cfg = project_root.and_then(|root| {
        ["wj.toml", "windjammer.toml"]
            .iter()
            .find_map(|n| crate::config::WjConfig::load_from_file(&root.join(n)).ok())
    });
    let sorted = |m: Option<&std::collections::HashMap<String, crate::config::DependencySpec>>| {
        let mut v: Vec<(String, crate::config::DependencySpec)> = m.map(|m| m.iter().map(|(k, s)| (k.clone(), s.clone())).collect()).unwrap_or_default();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    // `[dev-dependencies]` of the project under test: visible to the tests (this harness crate) and nowhere else.
    let dev_deps = sorted(cfg.as_ref().map(|c| &c.dev_dependencies));
    let project_deps = sorted(cfg.as_ref().map(|c| &c.dependencies));
    let lib_deps: Option<toml::value::Table> = lib_dir
        .and_then(|d| std::fs::read_to_string(d.join("Cargo.toml")).ok())
        .and_then(|c| toml::from_str::<toml::Value>(&c).ok())
        .and_then(|v| v.get("dependencies").and_then(|d| d.as_table()).cloned());
    // every crate a test may name by a path: a call needs no `use` (`probe_testing::open_fake("unit")`)
    let mut declared: Vec<String> = dev_deps.iter().chain(&project_deps).map(|(k, _)| k.replace('-', "_")).collect();
    declared.extend(lib_deps.iter().flat_map(|t| t.keys().map(|k| k.replace('-', "_"))));
    let mut roots = std::collections::BTreeSet::new();
    for module in module_names {
        let Ok(code) = std::fs::read_to_string(output_dir.join(format!("{module}.rs"))) else {
            continue;
        };
        for name in &declared {
            if names_crate_path(&code, name) {
                roots.insert(name.clone());
            }
        }
        for line in code.lines() {
            let rest = line.trim().strip_prefix("pub use ").or_else(|| line.trim().strip_prefix("use "));
            let Some(root) = rest.and_then(|r| r.split(|c: char| !(c.is_alphanumeric() || c == '_')).next()) else {
                continue;
            };
            if !root.is_empty() {
                roots.insert(root.to_string());
            }
        }
    }
    let builtin = ["std", "core", "alloc", "crate", "self", "super", "windjammer_runtime", "smallvec", "windjammer_tests"];
    let mut lines = Vec::new();
    for root in roots {
        if builtin.contains(&root.as_str()) || lib_crate == Some(root.as_str()) || module_names.contains(&root) {
            continue;
        }
        if root == "serde" {
            lines.push("serde = { version = \"1\", features = [\"derive\"] }".to_string());
            continue;
        }
        if let Some((name, spec)) = dev_deps.iter().find(|(k, _)| k.replace('-', "_") == root) {
            lines.push(crate::cargo_toml::dependency_management::dep_spec_to_cargo_line_with_base(name, spec, project_root));
            continue;
        }
        if let (Some(deps), Some(dir)) = (&lib_deps, lib_dir) {
            if let Some((name, spec)) = deps.iter().find(|(k, _)| k.replace('-', "_") == root) {
                lines.push(format_dependency_line(name, spec, dir));
                continue;
            }
        }
        if let Some((name, spec)) = project_deps.iter().find(|(k, _)| k.replace('-', "_") == root) {
            lines.push(crate::cargo_toml::dependency_management::dep_spec_to_cargo_line_with_base(name, spec, project_root));
        }
    }
    lines
}

/// Generate Rust test harness from Windjammer tests (`files` are already filter-selected).
pub(crate) fn generate_test_harness(
    output_dir: &Path,
    files: &[&DiscoveredFile],
    project_root: &Path,
    opts: &TestRunOptions,
) -> Result<()> {
    use std::fs;

    // Compile the library first so test codegen can load `emitted_rust_ref_params`
    // from metadata.json (otherwise format! temps miss `&` for demoted `&str` formals).
    let library_dependency = detect_and_compile_library(project_root, output_dir, opts)?;

    let mut module_names = Vec::new();
    for file in files {
        let output_file = compile_test_module(file, output_dir, library_dependency.as_ref())?;
        let rust_code = fs::read_to_string(&output_file)?;
        let cwd = project_root.canonicalize().ok();
        fs::write(&output_file, mark_tests(rust_code, &file.tests, cwd.as_deref()))?;
        module_names.push(file.module_name.clone());
    }
    // The project modules the tests reach (`use clue_board::..` → `use super::clue_board::..`) are compiled
    // beside them by the same build; the harness declares them too, or every such import is E0432.
    let test_modules = module_names.clone();
    for file in files {
        for module in reached_project_modules(file, output_dir)? {
            if !module_names.contains(&module) {
                module_names.push(module);
            }
        }
    }

    // Tests compiled above still contain `use crate::...`; point them at the library crate.
    if let Some((lib_crate_name, _, _, _)) = &library_dependency {
        for module_name in &test_modules {
            let output_file = output_dir.join(format!("{module_name}.rs"));
            if output_file.exists() {
                let rust_code = fs::read_to_string(&output_file)?;
                let rewritten = rewrite_test_crate_imports(&rust_code, lib_crate_name, &module_names);
                fs::write(&output_file, rewritten)?;
            }
        }
    }

    let _ = crate::rust_integration_tests::sync_rust_integration_tests(project_root);

    let runtime_path = opts
        .runtime_path
        .clone()
        .unwrap_or_else(crate::cargo_toml::find_windjammer_runtime_path);

    let (runtime_path, no_runtime_copy) = if let Some((_, _, lib_path, _)) = &library_dependency {
        windjammer_runtime_path_from_cargo_toml(&lib_path.join("Cargo.toml"))
            .map(|p| (p, true))
            .unwrap_or((runtime_path, opts.no_runtime_copy))
    } else {
        (runtime_path, opts.no_runtime_copy)
    };

    let runtime_dep_line = if no_runtime_copy {
        format!(
            "windjammer-runtime = {{ path = \"{}\", default-features = false, features = [\"full\"] }}",
            path_to_toml_string(&runtime_path)
        )
    } else {
        let test_runtime_path = output_dir.join("crates").join("windjammer-runtime");

        use colored::*;
        println!(
            "   {} Copying windjammer-runtime to test directory",
            "→".bright_blue().bold()
        );
        fs::create_dir_all(output_dir.join("crates"))
            .map_err(|e| anyhow::anyhow!("Failed to create crates directory: {}", e))?;

        if !runtime_path.exists() {
            anyhow::bail!(
                "windjammer-runtime source path does not exist: {}",
                runtime_path.display()
            );
        }

        copy_dir_recursive(&runtime_path, &test_runtime_path)
            .map_err(|e| anyhow::anyhow!("Failed to copy windjammer-runtime: {}", e))?;

        let runtime_cargo_toml = test_runtime_path.join("Cargo.toml");
        if runtime_cargo_toml.exists() {
            let content = fs::read_to_string(&runtime_cargo_toml)?;
            let patched = content
                .replace("version.workspace = true", "version = \"0.1.0\"")
                .replace("version = { workspace = true }", "version = \"0.1.0\"")
                .replace("edition.workspace = true", "edition = \"2021\"")
                .replace("edition = { workspace = true }", "edition = \"2021\"")
                .replace("authors.workspace = true", "authors = []")
                .replace("authors = { workspace = true }", "authors = []")
                .replace("license.workspace = true", "license = \"MIT\"")
                .replace("license = { workspace = true }", "license = \"MIT\"");
            fs::write(&runtime_cargo_toml, patched)?;
        }

        println!(
            "   {} windjammer-runtime copied successfully",
            "✓".green().bold()
        );

        "windjammer-runtime = { path = \"crates/windjammer-runtime\", default-features = false, features = [\"full\"] }"
            .to_string()
    };

    let library_dep_str =
        if let Some((lib_crate_name, lib_package_name, lib_path, _)) = library_dependency.clone() {
            format!(
                "\n{} = {{ path = \"{}\", package = \"{}\" }}",
                lib_crate_name,
                path_to_toml_string(&lib_path),
                lib_package_name
            )
        } else {
            String::new()
        };

    let cargo_toml = format!(
        r#"[package]
name = "windjammer-tests"
version = "{}"
edition = "2021"

[dependencies]
{}
smallvec = "1.13"{}

[lib]
name = "windjammer_tests"
path = "lib.rs"
"#,
        crate::cargo_cache::crate_version(output_dir), runtime_dep_line, library_dep_str
    );

    let mut cargo_toml = cargo_toml;
    let lib_dir = library_dependency.as_ref().map(|(_, _, p, _)| p.as_path());
    let lib_crate = library_dependency.as_ref().map(|(n, _, _, _)| n.as_str());
    for dep_line in test_crate_import_dependency_lines(output_dir, &module_names, lib_dir, lib_crate, Some(project_root)) {
        insert_dependency_line(&mut cargo_toml, &dep_line);
    }

    fs::write(output_dir.join("Cargo.toml"), cargo_toml)?;

    // Path dependencies built earlier may name another `windjammer-runtime` directory: one runtime per graph.
    let crate_runtime = if no_runtime_copy { runtime_path.clone() } else { output_dir.join("crates").join("windjammer-runtime") };
    crate::cargo_toml::runtime_alignment::align_path_dependencies_to_runtime(&output_dir.join("Cargo.toml"), &crate_runtime);

    // Declare exactly the modules compiled above (a module without a .rs file is E0583).
    fs::write(output_dir.join("lib.rs"), render_harness_lib_rs(&module_names))?;

    Ok(())
}

#[cfg(test)]
mod rewrite_import_tests {
    use super::rewrite_test_crate_imports;

    #[test]
    fn rewrites_use_crate_paths_to_library_crate() {
        let input = "use crate::domain::item::Item;\nuse crate::application::reports::build_summary_report;";
        let out = rewrite_test_crate_imports(input, "foobar_api", &[]);
        assert!(out.contains("use foobar_api::domain::item::Item;"));
        assert!(out.contains("use foobar_api::application::reports::build_summary_report;"));
        assert!(!out.contains("use crate::"));
    }

    #[test]
    fn rewrites_pub_use_crate_paths() {
        let input = "pub use crate::domain::*;";
        let out = rewrite_test_crate_imports(input, "test_lib", &[]);
        assert_eq!(out, "pub use test_lib::domain::*;");
    }

    #[test]
    fn rewrites_crate_qualified_struct_literals_and_types_in_bodies() {
        let input = "fn draft(name: String) -> crate::model::Account {\n    let a = crate::model::Account { name: name };\n    a\n}";
        let out = rewrite_test_crate_imports(input, "tcrepro", &[]);
        assert!(out.contains("-> tcrepro::model::Account"), "{out}");
        assert!(out.contains("let a = tcrepro::model::Account {"), "{out}");
        assert!(!out.contains("crate::"), "{out}");
    }

    #[test]
    fn keeps_paths_into_the_test_crates_own_modules() {
        let input = "let x = crate::model_test::helper(1);\nlet y = my_crate::model::f();";
        let out = rewrite_test_crate_imports(input, "tcrepro", &["model_test".to_string()]);
        assert_eq!(out, input);
    }

    #[test]
    fn leaves_non_crate_imports_unchanged() {
        let input = "use windjammer_runtime::test;\nuse std::collections::HashMap;";
        let out = rewrite_test_crate_imports(input, "foobar_api", &[]);
        assert_eq!(out, input);
    }
}

#[cfg(test)]
mod test_crate_dependency_tests {
    use super::test_crate_import_dependency_lines;

    #[test]
    fn serde_import_adds_serde_with_derive() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("a_test.rs"), "use serde::{Serialize, Deserialize};\nuse std::fs;\n").unwrap();
        let lines = test_crate_import_dependency_lines(dir.path(), &["a_test".to_string()], None, None, None);
        assert_eq!(lines, vec!["serde = { version = \"1\", features = [\"derive\"] }".to_string()]);
    }

    #[test]
    fn library_dependency_is_copied_with_absolute_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("Cargo.toml"), "[package]\nname=\"app\"\n[dependencies]\nwj_regex = { path = \"../dep\" }\n").unwrap();
        std::fs::write(dir.path().join("a_test.rs"), "use wj_regex::compile;\nuse app::run;\nuse windjammer_runtime::test;\n").unwrap();
        let lines = test_crate_import_dependency_lines(dir.path(), &["a_test".to_string()], Some(&lib), Some("app"), None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("wj_regex = { path = \"") && lines[0].contains("/dep\""), "{lines:?}");
    }

    #[test]
    fn dev_dependency_of_the_project_is_declared_for_the_tests() {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path().join("app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nwj_prop = { path = \"../wj-prop/build\" }\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("a_test.rs"), "use wj_prop::rng::new_rng;\n").unwrap();
        let lines = test_crate_import_dependency_lines(dir.path(), &["a_test".to_string()], None, None, Some(&project));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("wj_prop = { path = \"") && lines[0].contains("wj-prop/build"), "{lines:?}");
    }

    #[test]
    fn a_crate_named_by_a_path_call_is_declared_from_the_project() {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path().join("app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nprobe = { path = \"../probe\" }\nunused = \"1\"\n\n[dev-dependencies]\nprobe_testing = { path = \"../probe_testing\" }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("a_test.rs"),
            "fn t() {\n    assert_eq!(probe_testing::open_fake(\"unit\").label(), \"fake:unit\");\n    assert_eq!(probe::assertions(), \"on\");\n    let _ = my_unused::x;\n}\n",
        )
        .unwrap();
        let lines = test_crate_import_dependency_lines(dir.path(), &["a_test".to_string()], None, None, Some(&project));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("probe = { path = \"") && lines[1].starts_with("probe_testing = { path = \""), "{lines:?}");
        assert!(super::names_crate_path("::probe::Device", "probe") && !super::names_crate_path("my_probe::x", "probe"));
    }

    #[test]
    fn std_and_harness_crates_add_nothing() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("a_test.rs"), "use std::collections::HashMap;\nuse crate::x;\nuse smallvec::SmallVec;\n").unwrap();
        assert!(test_crate_import_dependency_lines(dir.path(), &["a_test".to_string()], None, None, None).is_empty());
    }
}
