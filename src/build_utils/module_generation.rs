//! `mod.rs` / `lib.rs` generation and stale module cleanup.

use anyhow::Result;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::file_operations::{copy_project_src_tree_into_output, copy_sibling_rs_from_parent};
use super::path_utilities::{is_submodule_output_dir, source_dir_for_output};

use crate::test_module_gate::is_test_module;

/// Post-transpile steps shared by `wj build --library` and `wj test --module-file`.
///
/// Generates scoped `mod.rs` when requested and strips `main()` for library crates.
pub fn apply_library_build_post_steps(
    input_path: &Path,
    output_dir: &Path,
    library: bool,
    module_file: bool,
) -> Result<()> {
    let multipass_handled_mod = input_path.is_dir() && library;
    if module_file && !multipass_handled_mod {
        if let Some((out_root, src_root)) = mod_file_layout_for_build(input_path, output_dir) {
            generate_mod_file_with_layout(
                output_dir,
                Some((out_root.as_path(), src_root.as_path())),
            )?;
        } else {
            generate_mod_file(output_dir)?;
        }
    }
    if library {
        super::file_operations::strip_main_functions(output_dir)?;
    }
    Ok(())
}

/// Parse `pub mod name;` lines from mod.wj (subset of module_system parsing; keeps build_utils free of `module_system`).
fn pub_mod_names_from_mod_wj(content: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.starts_with("pub mod ") {
            if let Some(name) = trimmed
                .strip_prefix("pub mod ")
                .and_then(|s| s.split_whitespace().next())
            {
                names.insert(name.trim_end_matches(';').to_string());
            }
        }
    }
    names
}

/// Cargo/layout directory names that must never become `pub mod` entries in generated output.
/// Leftover `gen/src/` or `build/src/` trees must not split type identity (`foo::Bar` vs `src::foo::Bar`).
fn is_reserved_cargo_layout_dir(name: &str) -> bool {
    matches!(
        name,
        "src" | "target" | "examples" | "benches" | "tests" | "build" | ".git"
    )
}

/// Whether `content` declares the module `name` (`mod name;`, `pub mod name;`, or an inline `pub mod name {`), one
/// declaration per line. The single declaration test for module generation and for the Cargo manifest's choice of
/// crate root (`cargo_toml::lib_root_file`).
pub(crate) fn mod_declared_in(content: &str, name: &str) -> bool {
    let decls = [format!("mod {name};"), format!("pub mod {name};")];
    let blocks = [format!("mod {name} {{"), format!("pub mod {name} {{")];
    content.lines().any(|l| {
        let l = l.trim();
        decls.iter().any(|d| l == d) || blocks.iter().any(|b| l.starts_with(b.as_str()))
    })
}

/// `#![cfg(...)]` on the first lines of a generated/hand-written `.rs` module file.
fn rs_inner_cfg_predicate(rs_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(rs_path).ok()?;
    let head: String = content.chars().take(512).collect();
    let start = head.find("#![cfg(")?;
    let rest = &head[start + "#![cfg(".len()..];
    let end = rest.find(')')?;
    let predicate = rest[..end].trim();
    if predicate.is_empty() {
        None
    } else {
        Some(predicate.to_string())
    }
}

/// Emit `#[cfg(...)]` + `pub mod name;` honoring test gates, `#![cfg]` in `name.rs`, and the project's
/// `[module_features]` declarations.
fn push_pub_mod_declaration(out: &mut String, output_dir: &Path, module: &str, features: &crate::config::ModuleFeatures) {
    if is_test_module(module) {
        out.push_str("#[cfg(test)]\n");
    }
    let rs_path = output_dir.join(format!("{module}.rs"));
    if let Some(predicate) = rs_inner_cfg_predicate(&rs_path) {
        out.push_str(&format!("#[cfg({predicate})]\n"));
    } else {
        out.push_str(&features.cfg_line(module));
    }
    out.push_str(&format!("pub mod {module};\n"));
}

/// The `[module_features]` that apply to a generated directory: those of the project its sources come from, else
/// of the project that contains the output.
fn module_features_for(output_dir: &Path, layout: Option<(&Path, &Path)>) -> crate::config::ModuleFeatures {
    let from_source = layout.map(|(_, src)| crate::config::ModuleFeatures::near(src)).unwrap_or_default();
    if from_source != crate::config::ModuleFeatures::default() {
        return from_source;
    }
    crate::config::ModuleFeatures::near(output_dir)
}

/// When `mod.wj` exists, stub-merge must not re-add stale `.rs` files for modules no longer
/// declared in `mod.wj` (the compiler already regenerated `mod.rs` without them). Hand-written
/// `foo.rs` without `foo.wj` is still merged when `mod.wj` exists but omits `foo` (legacy FFI pattern).
///
/// Crate binaries (`fn main`) left in the output dir by post-build steps must never be merged —
/// they are `[[bin]]` targets, not library modules (avoids rustc E0433 / WJ0006).
fn is_crate_binary_rs(path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    content.lines().any(|line| {
        let t = line.trim();
        t.starts_with("fn main(") || t.starts_with("pub fn main(")
    })
}

fn should_merge_extra_module(
    name: &str,
    sibling_source_dir: Option<&Path>,
    output_dir: &Path,
) -> bool {
    if is_crate_root_handwritten_module(output_dir, name) {
        return false;
    }
    let Some(sdir) = sibling_source_dir else {
        return true;
    };
    let mod_wj = sdir.join("mod.wj");
    if !mod_wj.exists() {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(&mod_wj) else {
        return true;
    };
    // Test modules are always auto-discovered (pit of success: no manual registration).
    if is_test_module(name) {
        return true;
    }
    let declared = pub_mod_names_from_mod_wj(&text);
    // If mod.wj has no explicit pub mod declarations, auto-discover all sibling modules.
    // An empty mod.wj is a directory marker, not an exclusion list.
    if declared.is_empty() {
        return true;
    }
    let wj_for_module = sdir.join(format!("{}.wj", name));
    if declared.contains(name) {
        return true;
    }
    // Explicit mod.wj module list omits undeclared .wj siblings (honor removal from mod.wj).
    if wj_for_module.exists() {
        return false;
    }
    // `ecs/query.wj` must not become a root `pub mod query` via stale `src/query.rs`.
    if super::path_utilities::wj_module_declared_in_subtree(sdir, name) {
        return false;
    }
    true
}

/// Hand-written module declared in crate-root `lib.rs` and living beside the transpile output
/// (e.g. `types-crate/ffi/` + `lib.rs` with `mod ffi; include!("gen/mod.rs")`). Must not be
/// re-declared inside `gen/mod.rs` or rustc reports E0428 duplicate definitions.
fn is_crate_root_handwritten_module(output_dir: &Path, name: &str) -> bool {
    let Some(crate_root) = output_dir.parent() else {
        return false;
    };
    let lib_rs = crate_root.join("lib.rs");
    let Ok(lib_content) = std::fs::read_to_string(&lib_rs) else {
        return false;
    };
    if !lib_content.contains("include!(") || !mod_declared_in(&lib_content, name) {
        return false;
    }
    // Module must live at crate root as hand-written Rust (no `.wj` source).
    let src_dir = crate_root.join("src");
    if src_dir.join(format!("{name}.wj")).exists() {
        return false;
    }
    if crate_root.join(format!("{name}.wj")).exists() {
        return false;
    }
    let module_dir = crate_root.join(name);
    let module_rs = crate_root.join(format!("{name}.rs"));
    (module_dir.is_dir() && module_dir.join("mod.rs").exists()) || module_rs.is_file()
}

/// Generate mod.rs file with pub mod declarations and re-exports.
/// Recursively generates mod.rs for nested subdirectories (e.g., ui/mod.rs, components/mod.rs).
/// For the root directory, generates `lib.rs` if no `lib.rs` exists (to serve as crate root
/// without invalid `use super::*`).
pub fn generate_mod_file(output_dir: &Path) -> Result<()> {
    generate_mod_file_with_layout(output_dir, None)
}

/// Derive `(output_root, source_root)` for scoped `--module-file` generation after a single-file
/// or directory transpile into a subdirectory (e.g. `src/ffi/api.wj` → `gen/ffi/`).
pub(crate) fn mod_file_layout_for_build(
    input_path: &Path,
    output_dir: &Path,
) -> Option<(PathBuf, PathBuf)> {
    if input_path.is_file() {
        let source_root = crate::project_paths::find_source_root(input_path)?;
        let file_dir = input_path.parent()?;
        let src_module = if file_dir == source_root {
            source_root.to_path_buf()
        } else if let Ok(rel) = file_dir.strip_prefix(source_root) {
            if rel.as_os_str().is_empty() {
                source_root.to_path_buf()
            } else {
                source_root.join(rel)
            }
        } else {
            file_dir.to_path_buf()
        };
        Some((output_dir.to_path_buf(), src_module))
    } else if input_path.is_dir() {
        let src_base =
            std::fs::canonicalize(input_path).unwrap_or_else(|_| input_path.to_path_buf());
        Some((output_dir.to_path_buf(), src_base))
    } else {
        None
    }
}

/// Same as [`generate_mod_file`], but when `layout` is `Some((output_root, source_root))`, stub-merge
/// of extra `*.rs` siblings respects `mod.wj` (avoids re-adding removed modules).
pub(crate) fn generate_mod_file_with_layout(
    output_dir: &Path,
    layout: Option<(&Path, &Path)>,
) -> Result<()> {
    copy_project_src_tree_into_output(output_dir, layout)?;
    copy_sibling_rs_from_parent(output_dir, layout)?;
    generate_mod_file_recursive(output_dir, layout)?;

    let mod_rs = output_dir.join("mod.rs");
    let lib_rs = output_dir.join("lib.rs");

    if mod_rs.exists() {
        if is_submodule_output_dir(output_dir) {
            if lib_rs.exists() {
                std::fs::remove_file(&lib_rs)?;
            }
            let cargo_toml_path = output_dir.join("Cargo.toml");
            if cargo_toml_path.exists() {
                if let Ok(toml_content) = std::fs::read_to_string(&cargo_toml_path) {
                    if toml_content.contains("path = \"lib.rs\"") {
                        let updated =
                            toml_content.replace("path = \"lib.rs\"", "path = \"mod.rs\"");
                        std::fs::write(&cargo_toml_path, updated)?;
                    }
                }
            }
        } else {
            // Crate root: derive lib.rs from mod.rs (strip `use super::*` only used for nested modules).
            let content = std::fs::read_to_string(&mod_rs)?;
            let mut cleaned: String = content
                .lines()
                .filter(|line| {
                    let t = line.trim();
                    t != "use super::*;" && t != "#[allow(unused_imports)]"
                })
                .collect::<Vec<&str>>()
                .join("\n");
            let lib_items_path = output_dir.join("_lib_items.rs");
            if lib_items_path.exists() {
                if let Ok(items_content) = std::fs::read_to_string(&lib_items_path) {
                    let has_code = items_content.lines().any(|line| {
                        let t = line.trim();
                        !(t.is_empty()
                            || t.starts_with("//")
                            || t.starts_with("#[")
                            || t.starts_with("use ")
                            || (t.starts_with("pub mod ") && t.ends_with(';'))
                            || (t.starts_with("mod ") && t.ends_with(';'))
                            || (t.starts_with("pub use ") && t.ends_with("::*;")))
                    });
                    if has_code {
                        cleaned.push_str("\n// Code from lib.wj\n");
                        for line in items_content.lines() {
                            let trimmed = line.trim();
                            if trimmed.starts_with("pub mod ") && trimmed.ends_with(';') {
                                continue;
                            }
                            if trimmed.starts_with("mod ") && trimmed.ends_with(';') {
                                continue;
                            }
                            if trimmed.starts_with("pub use ") && trimmed.ends_with(';') {
                                continue;
                            }
                            if trimmed == "#[allow(unused_imports)]" || trimmed == "use super::*;" {
                                continue;
                            }
                            cleaned.push_str(line);
                            cleaned.push('\n');
                        }
                    }
                }
                let _ = std::fs::remove_file(&lib_items_path);
            }
            std::fs::write(&lib_rs, cleaned + "\n")?;
            // Regenerating lib.rs drops the `tests/lib.rs` hook; restore it for crates that have one.
            crate::rust_integration_tests::wire_tests_lib_into_crate_root(output_dir)?;

            if lib_rs.exists() {
                let cargo_toml_path = output_dir.join("Cargo.toml");
                if cargo_toml_path.exists() {
                    if let Ok(toml_content) = std::fs::read_to_string(&cargo_toml_path) {
                        if toml_content.contains("path = \"mod.rs\"") {
                            let updated =
                                toml_content.replace("path = \"mod.rs\"", "path = \"lib.rs\"");
                            std::fs::write(&cargo_toml_path, updated)?;
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

/// Recursively generate mod.rs for a directory and all its subdirectories.
/// Processes subdirectories first (depth-first) so parent mod.rs can reference child modules.
/// The `mod.rs` of one directory module (and its subdirectories), written as a project build writes it.
pub(crate) fn generate_directory_mod_file(dir: &Path, layout: Option<(&Path, &Path)>) -> Result<()> {
    generate_mod_file_recursive(dir, layout)
}

fn generate_mod_file_recursive(output_dir: &Path, layout: Option<(&Path, &Path)>) -> Result<()> {
    use colored::*;
    use std::fs;
    let features = module_features_for(output_dir, layout);

    // Step 1: Recursively generate mod.rs for subdirectories that have .rs files
    let subdirs: Vec<_> = fs::read_dir(output_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| !is_reserved_cargo_layout_dir(n))
                    .unwrap_or(true)
        })
        .collect();

    for subdir in &subdirs {
        let has_rs_files = fs::read_dir(subdir)
            .ok()
            .map(|entries| {
                entries.filter_map(|e| e.ok()).any(|e| {
                    let p = e.path();
                    p.is_file()
                        && p.extension().and_then(|s| s.to_str()) == Some("rs")
                        && p.file_name().and_then(|n| n.to_str()) != Some("mod.rs")
                })
            })
            .unwrap_or(false);
        let has_rs_subdirs = fs::read_dir(subdir)
            .ok()
            .map(|entries| entries.filter_map(|e| e.ok()).any(|e| e.path().is_dir()))
            .unwrap_or(false);
        if has_rs_files || has_rs_subdirs {
            generate_mod_file_recursive(subdir, layout)?;
        }
    }

    let sibling_src = source_dir_for_output(output_dir, layout);

    // Step 2: If a compiler-generated mod.rs exists (from compiling mod.wj),
    // preserve it but also discover hand-written modules not already declared.
    let existing_mod_rs = output_dir.join("mod.rs");
    let mod_items_path_check = output_dir.join("_mod_items.rs");
    // When _mod_items.rs exists, the compiler just freshly produced mod.wj output.
    // Delete the stale mod.rs so it gets regenerated from scratch below, preventing
    // incremental builds from duplicating trait/struct/impl definitions.
    if mod_items_path_check.exists() && existing_mod_rs.exists() {
        let _ = fs::remove_file(&existing_mod_rs);
    }
    if existing_mod_rs.exists() {
        if let Ok(content) = fs::read_to_string(&existing_mod_rs) {
            let is_auto_generated = content.starts_with("// Auto-generated mod.rs")
                || content.starts_with("// Module declarations");
            if !is_auto_generated {
                // Clean up stale _mod_items references AND previously-merged
                // mod.wj content from prior builds. Without this, incremental
                // builds would re-append _mod_items.rs content each time,
                // producing duplicate struct/trait/impl definitions.
                let mut filtered_lines = Vec::new();
                let mut in_mod_wj_section = false;
                for l in content.lines() {
                    let t = l.trim();
                    if t == "pub mod _mod_items;"
                        || t == "pub use _mod_items::*;"
                        || t == "mod _mod_items;"
                        || t == "pub mod _lib_items;"
                        || t == "pub use _lib_items::*;"
                        || t == "mod _lib_items;"
                    {
                        continue;
                    }
                    if t == "// Code from mod.wj (traits, structs, impls)" {
                        in_mod_wj_section = true;
                        continue;
                    }
                    if in_mod_wj_section {
                        continue;
                    }
                    filtered_lines.push(l);
                }
                let content = filtered_lines.join("\n") + "\n";
                // Stub / hand-merged mod.rs: add sibling `foo.rs` modules and `foo/mod.rs` dirs.
                let mut extra_modules = Vec::new();
                for entry in fs::read_dir(output_dir)? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.is_dir() {
                        if let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) {
                            if !is_reserved_cargo_layout_dir(dir_name)
                                && path.join("mod.rs").exists()
                                && !mod_declared_in(&content, dir_name)
                                && should_merge_extra_module(
                                    dir_name,
                                    sibling_src.as_deref(),
                                    output_dir,
                                )
                            {
                                extra_modules.push(dir_name.to_string());
                            }
                        }
                    } else if path.is_file() {
                        if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
                            if file_name.ends_with(".rs")
                                && file_name != "mod.rs"
                                && file_name != "main.rs"
                                && file_name != "lib.rs"
                                && file_name != "_mod_items.rs"
                                && file_name != "_lib_items.rs"
                            {
                                if let Some(module_name) = file_name.strip_suffix(".rs") {
                                    if module_name.contains('.') {
                                        continue;
                                    }
                                    // Post-build [[bin]] leftovers (fn main) are not lib modules.
                                    if is_crate_binary_rs(&path) {
                                        continue;
                                    }
                                    if !mod_declared_in(&content, module_name)
                                        && should_merge_extra_module(
                                            module_name,
                                            sibling_src.as_deref(),
                                            output_dir,
                                        )
                                    {
                                        extra_modules.push(module_name.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
                let mut updated = content.clone();
                if !extra_modules.is_empty() {
                    extra_modules.sort();
                    for m in &extra_modules {
                        updated.push('\n');
                        push_pub_mod_declaration(&mut updated, output_dir, m, &features);
                        if !is_test_module(m) {
                            updated.push_str(&format!("pub use {m}::*;\n"));
                        }
                    }
                    updated.push('\n');
                }
                // Merge _mod_items.rs (compiled mod.wj code) into this mod.rs
                let mod_items_path = output_dir.join("_mod_items.rs");
                if mod_items_path.exists() {
                    if let Ok(items_content) = fs::read_to_string(&mod_items_path) {
                        let has_code = items_content.lines().any(|line| {
                            let t = line.trim();
                            !(t.is_empty()
                                || t.starts_with("//")
                                || t.starts_with("#[")
                                || t.starts_with("use ")
                                || (t.starts_with("pub mod ") && t.ends_with(';'))
                                || (t.starts_with("mod ") && t.ends_with(';'))
                                || (t.starts_with("pub use ") && t.ends_with("::*;")))
                        });
                        if has_code {
                            updated.push_str("\n// Code from mod.wj (traits, structs, impls)\n");
                            for line in items_content.lines() {
                                let trimmed = line.trim();
                                if trimmed.starts_with("pub mod ") && trimmed.ends_with(';') {
                                    continue;
                                }
                                if trimmed.starts_with("mod ") && trimmed.ends_with(';') {
                                    continue;
                                }
                                if trimmed.starts_with("pub use ") && trimmed.ends_with(';') {
                                    continue;
                                }
                                if trimmed == "#[allow(unused_imports)]" {
                                    continue;
                                }
                                if trimmed == "use super::*;" {
                                    continue;
                                }
                                updated.push_str(line);
                                updated.push('\n');
                            }
                        }
                    }
                    let _ = fs::remove_file(&mod_items_path);
                }
                if updated != content {
                    fs::write(&existing_mod_rs, updated)?;
                }
                return Ok(());
            }
        }
    }

    // Step 3: Generate mod.rs for this directory
    let mut modules = Vec::new();
    let mut type_exports: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();

    for entry in fs::read_dir(output_dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file() {
            if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
                if file_name.ends_with(".rs")
                    && file_name != "mod.rs"
                    && file_name != "main.rs"
                    && file_name != "lib.rs"
                    && file_name != "_mod_items.rs"
                    && file_name != "_lib_items.rs"
                {
                    if let Some(module_name) = file_name.strip_suffix(".rs") {
                        // Prefer `foo/` directory modules over stale sibling `foo.rs`.
                        if output_dir.join(module_name).is_dir() {
                            continue;
                        }
                        // Skip filenames with dots (e.g. "vnode.stable.rs") — invalid Rust module names.
                        if module_name.contains('.') {
                            continue;
                        }
                        // Post-build [[bin]] leftovers (fn main) are not lib modules.
                        if is_crate_binary_rs(&path) {
                            continue;
                        }
                        modules.push(module_name.to_string());

                        let content = fs::read_to_string(&path)?;
                        let mut exports = Vec::new();

                        for line in content.lines() {
                            let trimmed = line.trim();
                            if trimmed.starts_with("pub struct ") {
                                if let Some(name) = trimmed
                                    .strip_prefix("pub struct ")
                                    .and_then(|s| s.split_whitespace().next())
                                {
                                    exports.push(name.to_string());
                                }
                            } else if trimmed.starts_with("pub enum ") {
                                if let Some(name) = trimmed
                                    .strip_prefix("pub enum ")
                                    .and_then(|s| s.split_whitespace().next())
                                {
                                    exports.push(name.to_string());
                                }
                            }
                        }

                        if !exports.is_empty() {
                            type_exports.insert(module_name.to_string(), exports);
                        }
                    }
                }
            }
        } else if path.is_dir() {
            if let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) {
                if is_reserved_cargo_layout_dir(dir_name) {
                    continue;
                }
                let mod_rs_path = path.join("mod.rs");
                if mod_rs_path.exists()
                    && should_merge_extra_module(dir_name, sibling_src.as_deref(), output_dir)
                {
                    modules.push(dir_name.to_string());
                }
            }
        }
    }

    if modules.is_empty() && !output_dir.join("_mod_items.rs").exists() {
        return Ok(());
    }

    modules.sort();
    modules.dedup();

    // When mod.wj declares explicit modules, filter out stale .rs files for modules
    // that are no longer declared. Without this, a removed module (e.g. `beta`) stays
    // in mod.rs because its .rs file persists from the previous build.
    modules.retain(|m| should_merge_extra_module(m, sibling_src.as_deref(), output_dir));

    if modules.is_empty() && !output_dir.join("_mod_items.rs").exists() {
        return Ok(());
    }

    let mut symbol_conflicts: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();

    for (module, exports) in &type_exports {
        for symbol in exports {
            symbol_conflicts
                .entry(symbol.clone())
                .or_default()
                .push(module.clone());
        }
    }

    let conflicting_symbols: std::collections::HashSet<String> = symbol_conflicts
        .iter()
        .filter(|(_, modules_list)| modules_list.len() > 1)
        .map(|(symbol, _)| symbol.clone())
        .collect();

    let modules_with_conflicts: std::collections::HashSet<String> = symbol_conflicts
        .iter()
        .filter(|(_, modules_list)| modules_list.len() > 1)
        .flat_map(|(_, modules_list)| modules_list.clone())
        .collect();

    if !conflicting_symbols.is_empty() {
        println!("{} Detected conflicting symbol exports:", "⚠".yellow());
        for (symbol, modules_list) in &symbol_conflicts {
            if modules_list.len() > 1 {
                println!(
                    "  • {} exported by: {}",
                    symbol.cyan(),
                    modules_list.join(", ")
                );
            }
        }
        println!(
            "{} Using selective re-exports for conflicting modules",
            "→".yellow()
        );
    }

    // Pre-read _mod_items.rs to extract selective re-exports from mod.wj.
    // When the user writes `pub use camera2d::Camera2D` in mod.wj, the codegen
    // produces `pub use self::camera2d::Camera2D;`. We use these instead of
    // wildcard re-exports to respect the user's intent.
    let mod_items_path = output_dir.join("_mod_items.rs");
    let mod_items_content = mod_items_path
        .exists()
        .then(|| fs::read_to_string(&mod_items_path).ok())
        .flatten();

    // Collect user-defined re-exports from _mod_items.rs (both wildcard and selective).
    // These come from explicit `pub use` declarations in the user's mod.wj.
    // Skip re-exports of test modules -- they are gated with #[cfg(test)] and
    // would cause unresolved import errors in non-test builds.
    let mut user_reexports: Vec<String> = Vec::new();
    let mut has_real_code = false;
    if let Some(ref items_content) = mod_items_content {
        for line in items_content.lines() {
            let t = line.trim();
            if t.starts_with("pub use ") && t.ends_with(';') {
                let reexport_module = t
                    .trim_start_matches("pub use ")
                    .trim_start_matches("self::")
                    .split("::")
                    .next()
                    .unwrap_or("");
                if is_test_module(reexport_module) {
                    continue;
                }
                user_reexports.push(t.to_string());
            }
            if !(t.is_empty()
                || t.starts_with("//")
                || t.starts_with("#[")
                || t.starts_with("use ")
                || (t.starts_with("pub mod ") && t.ends_with(';'))
                || (t.starts_with("mod ") && t.ends_with(';'))
                || (t.starts_with("pub use ") && t.ends_with(';')))
            {
                has_real_code = true;
            }
        }
    }

    // When `_mod_items.rs` is absent (incremental regen), fall back to source `mod.wj`
    // so cross-crate `pub use other_crate::Item` survives into auto-generated mod.rs.
    if user_reexports.is_empty() {
        if let Some(ref src_dir) = sibling_src {
            let mod_wj = src_dir.join("mod.wj");
            if mod_wj.exists() {
                if let Ok(wj_content) = fs::read_to_string(&mod_wj) {
                    let local_modules: std::collections::HashSet<&str> =
                        modules.iter().map(|s| s.as_str()).collect();
                    let (_, pub_uses) =
                        crate::module_system::import_resolution::parse_mod_declarations(
                            &wj_content,
                        );
                    for path in pub_uses {
                        let first = path.split("::").next().unwrap_or("");
                        if is_test_module(first) {
                            continue;
                        }
                        if local_modules.contains(first) {
                            user_reexports.push(format!("pub use self::{};", path));
                        } else {
                            // External crate (e.g. search_index::Bm25Index) — keep absolute path.
                            user_reexports.push(format!("pub use {};", path));
                        }
                    }
                }
            }
        }
    }
    let has_user_reexports = !user_reexports.is_empty();

    let mut content = String::from("// Auto-generated mod.rs by Windjammer CLI\n");
    content.push_str("// This file declares all generated Windjammer modules\n\n");

    for module in &modules {
        push_pub_mod_declaration(&mut content, output_dir, module, &features);
    }

    content.push_str("\n// Re-export public items\n");

    if has_user_reexports {
        // Use the user's re-exports from mod.wj
        for reexport in &user_reexports {
            content.push_str(reexport);
            content.push('\n');
        }
    } else {
        // No explicit re-exports in mod.wj; generate wildcards
        for module in &modules {
            if is_test_module(module) {
                continue;
            }

            let gate = features.cfg_line(module);

            if modules_with_conflicts.contains(module) {
                if let Some(exports) = type_exports.get(module) {
                    for symbol in exports {
                        if !conflicting_symbols.contains(symbol) {
                            content.push_str(&gate);
                            content.push_str(&format!("pub use {}::{};\n", module, symbol));
                        }
                    }
                }
            } else {
                content.push_str(&gate);
                content.push_str(&format!("pub use {}::*;\n", module));
            }
        }
    }

    // Append real code from mod.wj (traits, structs, impls, functions).
    // P3.572: `--module-file` may call generate_mod_file twice. The first pass
    // merges `_mod_items.rs` then deletes it; the second must not drop the
    // already-merged "// Code from mod.wj" section from the existing file.
    let mut appended_mod_wj_code = false;
    if has_real_code {
        if let Some(ref items_content) = mod_items_content {
            content.push_str("\n// Code from mod.wj (traits, structs, impls)\n");
            for line in items_content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("pub mod ") && trimmed.ends_with(';') {
                    continue;
                }
                if trimmed.starts_with("mod ") && trimmed.ends_with(';') {
                    continue;
                }
                if trimmed.starts_with("pub use ") && trimmed.ends_with(';') {
                    continue;
                }
                if trimmed == "#[allow(unused_imports)]" {
                    continue;
                }
                if trimmed == "use super::*;" {
                    continue;
                }
                content.push_str(line);
                content.push('\n');
            }
            appended_mod_wj_code = true;
        }
    }
    if !appended_mod_wj_code {
        if let Ok(existing) = fs::read_to_string(&existing_mod_rs) {
            if let Some(preserved) = extract_mod_wj_code_section(&existing) {
                content.push_str("\n// Code from mod.wj (traits, structs, impls)\n");
                content.push_str(&preserved);
                if !preserved.ends_with('\n') {
                    content.push('\n');
                }
            }
        }
    }

    if mod_items_path.exists() {
        let _ = fs::remove_file(&mod_items_path);
    }

    let mod_file_path = output_dir.join("mod.rs");
    fs::write(&mod_file_path, content)?;

    println!(
        "{} Generated mod.rs with {} modules in {}",
        "✓".green(),
        modules.len(),
        output_dir.display()
    );

    Ok(())
}

/// Body after `// Code from mod.wj (traits, structs, impls)` in a prior mod.rs.
/// Used when `_mod_items.rs` was already consumed by an earlier `--module-file` pass.
fn extract_mod_wj_code_section(existing_mod_rs: &str) -> Option<String> {
    const MARKER: &str = "// Code from mod.wj (traits, structs, impls)";
    let mut lines = existing_mod_rs.lines();
    while let Some(line) = lines.next() {
        if line.trim() == MARKER {
            let mut body = String::new();
            for rest in lines {
                body.push_str(rest);
                body.push('\n');
            }
            let has_code = body.lines().any(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with("//")
            });
            return has_code.then_some(body);
        }
    }
    None
}

/// Cleanup stale .rs files that conflict with generated directory modules.
/// When a hand-written lighting.rs exists but we've generated a lighting/ directory
/// with mod.rs, Rust complains about finding the module at two locations.
/// This function recursively walks the output directory and removes such stale files.
pub fn cleanup_stale_module_files(output_dir: &Path) -> Result<()> {
    cleanup_stale_module_files_recursive(output_dir)
}

pub fn cleanup_stale_module_files_recursive(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // Check if a sibling .rs file exists with the same name as this directory
                let dir_name = path.file_name().unwrap().to_string_lossy();

                // NEVER remove crate root files (lib.rs, main.rs)
                if dir_name == "lib" || dir_name == "main" {
                    cleanup_stale_module_files_recursive(&path)?;
                    continue;
                }

                let sibling_rs = dir.join(format!("{}.rs", dir_name));

                if sibling_rs.exists() {
                    // Check that the directory has a mod.rs (confirming it's a module directory)
                    let mod_rs = path.join("mod.rs");
                    if mod_rs.exists() {
                        eprintln!(
                            "  Removing stale {}.rs (conflicts with {}/mod.rs)",
                            dir_name, dir_name
                        );
                        std::fs::remove_file(&sibling_rs)?;
                        // Also remove the .rs.map file if it exists
                        let sibling_map = dir.join(format!("{}.rs.map", dir_name));
                        if sibling_map.exists() {
                            std::fs::remove_file(&sibling_map)?;
                        }
                    }
                }

                // Recurse into subdirectories
                cleanup_stale_module_files_recursive(&path)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod cfg_gated_module_tests {
    use super::*;
    use std::fs;

    #[test]
    fn rs_inner_cfg_predicate_reads_wasm_arch_gate() {
        let temp = tempfile::tempdir().unwrap();
        let rs = temp.path().join("examples_wasm.rs");
        fs::write(
            &rs,
            "#![cfg(target_arch = \"wasm32\")]\n\npub fn run() {}\n",
        )
        .unwrap();
        assert_eq!(
            rs_inner_cfg_predicate(&rs).as_deref(),
            Some("target_arch = \"wasm32\"")
        );
    }

    #[test]
    fn push_pub_mod_declaration_emits_matching_cfg() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("desktop_app.rs"),
            "#![cfg(feature = \"desktop\")]\npub struct DesktopApp;\n",
        )
        .unwrap();
        let mut out = String::new();
        push_pub_mod_declaration(&mut out, temp.path(), "desktop_app", &crate::config::ModuleFeatures::default());
        assert!(
            out.contains("#[cfg(feature = \"desktop\")]\n")
                && out.contains("pub mod desktop_app;\n"),
            "got:\n{out}"
        );
    }

    #[test]
    fn extract_mod_wj_code_section_keeps_inline_struct() {
        let existing = r#"// Auto-generated mod.rs by Windjammer CLI
pub mod host_helpers;
pub use host_helpers::*;

// Code from mod.wj (traits, structs, impls)
pub struct Host {
    pub ticks: i64,
}
"#;
        let body = extract_mod_wj_code_section(existing).expect("section");
        assert!(
            body.contains("pub struct Host"),
            "P3.572: preserved section must include Host; got:\n{body}"
        );
    }
}

#[cfg(test)]
mod cross_crate_pub_use_tests {
    use super::*;
    use std::fs;

    #[test]
    fn regenerates_cross_crate_pub_use_from_mod_wj_without_mod_items() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("gen/observability");
        let src = temp.path().join("src/observability");
        fs::create_dir_all(&out).unwrap();
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("mod.wj"),
            "pub mod observability_layer\npub use observability_layer::ObservabilityLayer\npub use search_index::Bm25Index\npub use search_index::PartTextStats\n",
        )
        .unwrap();
        fs::write(
            out.join("observability_layer.rs"),
            "pub struct ObservabilityLayer;\n",
        )
        .unwrap();
        // Auto-generated mod.rs WITHOUT cross-crate re-exports (bug state).
        fs::write(
            out.join("mod.rs"),
            "// Auto-generated mod.rs by Windjammer CLI\npub mod observability_layer;\n\n// Re-export public items\npub use observability_layer::*;\n",
        )
        .unwrap();

        let out_root = temp.path().join("gen");
        let src_root = temp.path().join("src");
        generate_mod_file_with_layout(&out, Some((&out_root, &src_root))).unwrap();

        let regenerated = fs::read_to_string(out.join("mod.rs")).unwrap();
        assert!(
            regenerated.contains("pub use search_index::Bm25Index"),
            "expected cross-crate Bm25Index re-export, got:\n{regenerated}"
        );
        assert!(
            regenerated.contains("pub use search_index::PartTextStats"),
            "expected cross-crate PartTextStats re-export, got:\n{regenerated}"
        );
    }
}
