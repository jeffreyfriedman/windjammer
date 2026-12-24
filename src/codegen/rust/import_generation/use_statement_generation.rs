//! Main `generate_use` dispatcher and non-stdlib path rules.

use super::external_imports;
use crate::codegen::rust::CodeGenerator;

impl CodeGenerator<'_> {
    pub(in crate::codegen::rust) fn generate_use(
        &self,
        path: &[String],
        alias: Option<&str>,
        is_pub: bool,
    ) -> String {
        let pub_prefix = if is_pub { "pub " } else { "" };

        if path.is_empty() {
            return String::new();
        }

        let full_path = path.join(".");

        // SPECIAL CASE: crate::super:: is invalid in Rust - super must be at path start
        // Windjammer "use super::enemy::Enemy" may be parsed as crate.super.enemy.Enemy
        let normalized_for_super = full_path.replace('.', "::");
        if normalized_for_super.starts_with("crate::super::") {
            let path_without_crate = normalized_for_super.strip_prefix("crate::").unwrap();
            return format!("{}use {};\n", pub_prefix, path_without_crate);
        }

        // mod.rs: `crate::<this_module>::X` means the current directory module, not the crate root.
        // Emit `self::` so Rust resolves child modules (fixes E0432).
        if self.is_output_mod_rs() {
            let norm = full_path.replace('.', "::");
            if norm.starts_with("crate::") && !norm.starts_with("crate::super::") {
                if let Some(rest) = norm.strip_prefix("crate::") {
                    if let Some(mod_dir) = self.output_module_dirs().and_then(|dirs| dirs.last().cloned()) {
                        let first_seg = rest.split("::").next().unwrap_or("");
                        if first_seg == mod_dir {
                            if let Some(line) = self_relative_use(pub_prefix, rest, first_seg, alias) {
                                return line;
                            }
                        }
                    }
                }
            }
        }

        // SPECIAL CASE: Handle crate:: imports when in nested module output
        // Examples:
        // - use crate::scene::{A, B} -> use crate::generated::scene::{A, B}
        // - use crate::scene::Scene -> use crate::generated::scene::Scene
        // This applies to both braced and non-braced imports
        if full_path.starts_with("crate::") || full_path.starts_with("crate.") {
            let normalized = full_path.replace('.', "::");

            // Braced crate imports: expand each type to its defining submodule (fixes E0432).
            if normalized.contains("::{") && normalized.contains('}') {
                let braced = self.expand_braced_crate_import(&normalized, alias, is_pub);
                if !braced.is_empty() {
                    return braced;
                }
            }

            // Find the module root (e.g., "generated", "build", "out")
            let module_root = if self.is_module {
                self.get_module_root_name()
            } else {
                None
            };

            let rewritten = if let Some(root_name) = module_root {
                // Rewrite: crate::scene::X -> crate::generated::scene::X
                let path_without_crate = normalized.strip_prefix("crate::").unwrap();
                format!("crate::{}::{}", root_name, path_without_crate)
            } else {
                normalized
            };

            let expanded = self.expand_crate_path_string(&rewritten);

            // TDD FIX: Preserve alias for crate:: imports
            if let Some(alias_name) = alias {
                return format!("{}use {} as {};\n", pub_prefix, expanded, alias_name);
            }
            return format!("{}use {};\n", pub_prefix, expanded);
        }

        // Handle stdlib imports FIRST (before glob handling)
        // This ensures std::ui::*, std::fs::*, etc. are properly skipped
        if let Some(out) = self.try_generate_std_import_use(&full_path, alias) {
            return out;
        }

        // Skip bare "std" imports
        if full_path == "std" {
            return String::new();
        }

        // Handle glob imports for non-stdlib modules: module.submodule.* -> use module::submodule::*;
        if full_path.ends_with(".*") {
            let path_without_glob = full_path.strip_suffix(".*").unwrap();
            // Replace dots with :: but remove any trailing ::
            let rust_path = path_without_glob
                .replace('.', "::")
                .trim_end_matches("::")
                .to_string();
            let module = self.sibling_module_path(&rust_path).unwrap_or(rust_path);
            return format!("{}use {}::*;\n", pub_prefix, module);
        }

        // Handle braced imports: module::{A, B, C} or module.{A, B, C}
        if (full_path.contains("::{") || full_path.contains(".{")) && full_path.contains('}') {
            // Try :: separator first, then . separator
            if let Some((base, items)) = full_path.split_once("::{") {
                let base = base.replace('.', "::");
                let module = self.sibling_module_path(&base).unwrap_or(base);
                return format!("{}use {}::{{{};\n", pub_prefix, module, items);
            } else if let Some((base, items)) = full_path.split_once(".{") {
                let rust_base = base.replace('.', "::");
                let module = self.sibling_module_path(&rust_base).unwrap_or(rust_base);
                return format!("{}use {}::{{{};\n", pub_prefix, module, items);
            }
        }

        // Handle relative imports: ./utils or ../utils or ./config::Config
        if full_path.starts_with("./") || full_path.starts_with("../") {
            // Strip the leading ./ or ../
            let stripped = full_path
                .strip_prefix("./")
                .or_else(|| full_path.strip_prefix("../"))
                .unwrap_or(&full_path);

            // Check if this is importing a specific item (e.g., ./config::Config)
            if stripped.contains("::") {
                // Split into module path and item
                let rust_path = stripped.replace('/', "::");
                // Check if the last segment looks like a type (uppercase)
                let segments: Vec<&str> = rust_path.split("::").collect();
                if let Some(last) = segments.last() {
                    if last.chars().next().is_some_and(|c| c.is_uppercase()) {
                        // Importing a specific type: ./config::Config -> use crate::config::Config;
                        return format!("{}use crate::{};\n", pub_prefix, rust_path);
                    }
                }
                // For crate::module imports, just import the module (not ::*)
                // This allows qualified usage like module::func() in the code
                return format!("{}use crate::{};\n", pub_prefix, rust_path);
            } else {
                // Module import: ./config
                // In the main entry point (is_module=false), modules are already in scope via pub mod declarations
                // In submodules (is_module=true), we need to explicitly use sibling modules
                let module_name = stripped.split('/').next_back().unwrap_or(stripped);
                if let Some(alias_name) = alias {
                    return format!(
                        "{}use crate::{} as {};\n",
                        pub_prefix, module_name, alias_name
                    );
                } else if self.is_module {
                    // In a module, we need to explicitly use sibling modules
                    return format!("{}use crate::{};\n", pub_prefix, module_name);
                } else {
                    // In main entry point, modules are already in scope
                    return String::new();
                }
            }
        }

        // Convert Windjammer's Go-style imports to Rust imports
        // Heuristic: If the last segment starts with an uppercase letter, it's likely a type/struct
        // Otherwise, it's a module and we should add ::*
        let rust_path = full_path.replace('.', "::");

        // TDD FIX: Paths starting with super:: must NOT get crate:: prepended
        // Rust requires super at path start: "use super::enemy::Enemy" not "use crate::super::enemy::Enemy"
        if rust_path.starts_with("super::") {
            return format!("{}use {};\n", pub_prefix, rust_path);
        }

        // TDD FIX: Bare paths referencing inline modules need self:: prefix.
        // In Rust, `pub use inner_module::MyType;` is E0432 when `inner_module`
        // is declared as `mod inner_module { ... }` in the same file.
        // Must be `pub use self::inner_module::MyType;` instead.
        if let Some(first_seg) = rust_path.split("::").next() {
            if self.inline_module_names.contains(first_seg) {
                if let Some(alias_name) = alias {
                    return format!("{}use self::{} as {};\n", pub_prefix, rust_path, alias_name);
                }
                return format!("{}use self::{};\n", pub_prefix, rust_path);
            }
        }

        // A crate the project's wj.toml declares (`use dep::m::T`) is that crate: the directory checks below look at the
        // filesystem around the build output, where a dependency's own directory can sit under the same name.
        if let Some(first_seg) = rust_path.split("::").next() {
            if rust_path.contains("::") && self.idiom.dependency_crates.contains(first_seg) {
                return match alias {
                    Some(a) => format!("{}use {} as {};\n", pub_prefix, rust_path, a),
                    None => format!("{}use {};\n", pub_prefix, rust_path),
                };
            }
        }

        // TDD FIX: Handle imports from sibling modules (Part 2 - Nested Import Bug)
        // When in a subdirectory (e.g., rendering/sprite.wj) and importing a sibling (texture::Texture),
        // we need to detect this and rewrite to super::texture::Texture
        //
        // Detection strategy:
        // 1. Check if we're in a subdirectory - check the INPUT file (.wj), not the output (.rs)
        //    because output might be flat (build/mod.rs) while input is nested (achievement/mod.wj)
        // 2. Check if the import is bare (no std::, crate::, super:: prefix)
        // 3. Assume it's a sibling module and use super:: prefix
        //
        // THE WINDJAMMER WAY: Smart defaults that work 99% of the time
        // TDD COMPILER FIX: Check INPUT file structure, not OUTPUT structure!
        // Output might be flat (build/*.rs) while input is nested (src/achievement/mod.wj)
        let is_in_subdirectory = self.current_wj_file.parent().is_some();

        // TDD FIX: Detect imports from parent module's re-exports
        // When in rendering/sprite.wj and seeing "use rendering::Texture",
        // this means the parent module's re-export, so convert to "use super::Texture"
        if is_in_subdirectory {
            if let Some(parent_dir) = self.output_module_dirs().and_then(|dirs| dirs.last().cloned()) {
                // Check if the import starts with our parent directory name
                if rust_path.starts_with(&format!("{}::", parent_dir)) {
                    if self.is_output_mod_rs() {
                        // mod.wj: `pub use animation::Animation` → self::animation::Animation (not super::Animation)
                        if let Some(alias_name) = alias {
                            return format!(
                                "{}use self::{} as {};\n",
                                pub_prefix, rust_path, alias_name
                            );
                        }
                        return format!("{}use self::{};\n", pub_prefix, rust_path);
                    }
                    // Strip the parent directory name and use super:: instead
                    let path_without_parent = rust_path
                        .strip_prefix(&format!("{}::", parent_dir))
                        .unwrap();
                    if let Some(alias_name) = alias {
                        return format!(
                            "{}use super::{} as {};\n",
                            pub_prefix, path_without_parent, alias_name
                        );
                    }
                    return format!("{}use super::{};\n", pub_prefix, path_without_parent);
                }
            }
        }

        // BUGFIX: Handle imports from sibling modules (flat directory structure)
        let common_sibling_modules = ["vec2", "vec3", "vec4", "mat4", "quat", "color"];

        // Extract first segment early so we can use it in multiple places
        let first_segment = rust_path.split("::").next().unwrap_or("");

        // TDD FIX: Dynamically detect if first_segment is a directory by checking the generated output directory
        let is_child_of_mod_rs = self.is_child_module_of_mod_rs_dir(first_segment);
        // A directory module beside this file's module (`use rendering::Texture` from `ui/hud.wj`; for a root file, the root's).
        let is_directory_prefix = !is_child_of_mod_rs
            && self.output_module_dirs().is_some_and(|dirs| {
                self.source_module_has_dir_child(&dirs[..dirs.len().saturating_sub(1)], first_segment)
            });

        // Handle super::super::math::vec3::Vec3 -> super::Vec3
        if rust_path.starts_with("super::super::") {
            // Extract the path after super::super::
            if let Some(rest_path) = rust_path.strip_prefix("super::super::") {
                // Find the actual type name (last segment)
                let segments: Vec<&str> = rest_path.split("::").collect();
                if let Some(type_name) = segments.last() {
                    if type_name.chars().next().is_some_and(|c| c.is_uppercase()) {
                        // It's a type, use just super::TypeName
                        return format!("{}use super::{};\n", pub_prefix, type_name);
                    }
                }
            }
        }

        // TDD FIX: Detect sibling modules dynamically by checking file existence
        let is_sibling_module_file = is_in_subdirectory && self.is_module_beside(first_segment);

        let is_actual_module_file = if is_sibling_module_file {
            !is_directory_prefix && first_segment != "super" && first_segment != "self"
        } else {
            common_sibling_modules.contains(&first_segment) && !is_directory_prefix
        };

        let _is_sibling_module =
            is_directory_prefix || is_actual_module_file || first_segment == "super";

        let import_prefix = self.import_prefix();

        if let Some(alias_name) = alias {
            if is_directory_prefix {
                if let Some(resolved) = self.rust_use_path_from_current_file(&rust_path) {
                    format!("{}use {} as {};\n", pub_prefix, resolved, alias_name)
                } else {
                    let rp = self.expand_bare_module_path_for_type(&rust_path);
                    format!(
                        "{}use {}{} as {};\n",
                        pub_prefix, import_prefix, rp, alias_name
                    )
                }
            } else if is_actual_module_file {
                format!("{}use {}::{} as {};\n", pub_prefix, self.sibling_module_scope(), rust_path, alias_name)
            } else {
                format!("{}use {} as {};\n", pub_prefix, rust_path, alias_name)
            }
        } else if rust_path.ends_with("::*") {
            format!("{}use {};\n", pub_prefix, rust_path)
        } else if is_directory_prefix {
            if let Some(resolved) = self.rust_use_path_from_current_file(&rust_path) {
                format!("{}use {};\n", pub_prefix, resolved)
            } else {
                let rp = self.expand_bare_module_path_for_type(&rust_path);
                format!("{}use {}{};\n", pub_prefix, import_prefix, rp)
            }
        } else if is_actual_module_file {
            format!("{}use {}::{};\n", pub_prefix, self.sibling_module_scope(), rust_path)
        } else if rust_path.starts_with("crate::") {
            let path_without_crate = rust_path.strip_prefix("crate::").unwrap();
            let pwc = self.expand_bare_module_path_for_type(path_without_crate);
            format!("{}use {}{};\n", pub_prefix, import_prefix, pwc)
        } else if rust_path.chars().next().is_some_and(|c| c.is_uppercase()) {
            format!("{}use {};\n", pub_prefix, rust_path)
        } else {
            let last_segment = rust_path.split("::").last().unwrap_or("");
            if last_segment
                .chars()
                .next()
                .is_some_and(|c| c.is_uppercase())
            {
                if is_in_subdirectory && is_sibling_module_file {
                    if self.is_output_mod_rs() {
                        format!("{}use self::{};\n", pub_prefix, rust_path)
                    } else {
                        format!("{}use {};\n", pub_prefix, rust_path)
                    }
                } else if rust_path.contains("::") {
                    let is_likely_internal =
                        self.source_module_declares_child(&[], first_segment);

                    let rp = self.expand_bare_module_path_for_type(&rust_path);
                    if is_likely_internal {
                        format!("{}use crate::{};\n", pub_prefix, rp)
                    } else {
                        format!("{}use {};\n", pub_prefix, rp)
                    }
                } else {
                    format!("{}use {};\n", pub_prefix, rust_path)
                }
            } else if rust_path.contains("::") {
                let is_likely_internal = self.source_module_declares_child(&[], first_segment);
                let is_external = external_imports::is_external_crate(first_segment);

                if is_likely_internal {
                    format!("{}use crate::{};\n", pub_prefix, rust_path)
                } else if is_external {
                    // External crate module - import the module itself, not glob its contents
                    format!("{}use {};\n", pub_prefix, rust_path)
                } else {
                    format!("{}use {};\n", pub_prefix, rust_path)
                }
            } else {
                format!("{}use {}::*;\n", pub_prefix, rust_path)
            }
        }
    }
}

impl CodeGenerator<'_> {
    /// The path from the file being generated to the root of the generated modules, nested output included.
    fn import_prefix(&self) -> String {
        match self.get_import_prefix_for_nested_output().filter(|_| self.is_module) {
            Some(nesting_level) => "super::".repeat(nesting_level),
            None => "crate::".to_string(),
        }
    }

    /// `module` (`model`, `shapes::round`) as a glob or a group import has to name it (`use model::*`, `use model::{P, one}`)
    /// when its first name is a module beside this file: where the import of one item of it starts, too. `None` when the
    /// path stands as it is written.
    fn sibling_module_path(&self, module: &str) -> Option<String> {
        let first = module.split("::").next().unwrap_or("");
        let named_from_a_root = matches!(first, "crate" | "self" | "super" | "std");
        if named_from_a_root || self.idiom.dependency_crates.contains(first) || self.inline_module_names.contains(first) {
            return None;
        }
        let is_folder = !self.is_child_module_of_mod_rs_dir(first)
            && self.output_module_dirs().is_some_and(|dirs| {
                self.source_module_has_dir_child(&dirs[..dirs.len().saturating_sub(1)], first)
            });
        if is_folder {
            let member = format!("{module}::*");
            let from_here = self.rust_use_path_from_current_file(&member);
            let path = from_here.unwrap_or_else(|| self.import_prefix() + &member);
            return path.strip_suffix("::*").map(str::to_string);
        }
        self.is_module_beside(first).then(|| format!("{}::{module}", self.sibling_module_scope()))
    }

    /// Does the module `name` stand beside this file, as a file or as a folder?
    fn is_module_beside(&self, name: &str) -> bool {
        self.current_wj_file.parent().is_some_and(|folder| {
            folder.join(format!("{name}.wj")).exists() || folder.join(format!("{name}.rs")).exists() || folder.join(name).is_dir()
        })
    }

    /// Path root under which a sibling `.wj` module file is reachable from the file being generated:
    /// the crate root for `main.wj` (a sibling is a crate-level module, never `super::`), `self` from a
    /// `mod.rs`, `super` from any other module file.
    fn sibling_module_scope(&self) -> &'static str {
        if !self.is_module {
            "crate"
        } else if self.is_output_mod_rs() {
            "self"
        } else {
            "super"
        }
    }
}

/// `crate::<this_module>::X` inside that module's `mod.rs` is `self::X`: the module segment is dropped.
/// Returns `None` when nothing remains below the module (the path names the module itself).
fn self_relative_use(pub_prefix: &str, rest: &str, first_seg: &str, alias: Option<&str>) -> Option<String> {
    let below = rest.strip_prefix(first_seg).unwrap_or(rest).trim_start_matches("::");
    if below.is_empty() {
        return None;
    }
    Some(match alias {
        Some(alias_name) => format!("{}use self::{} as {};\n", pub_prefix, below, alias_name),
        None => format!("{}use self::{};\n", pub_prefix, below),
    })
}
