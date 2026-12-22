//! Rust paths for names: runtime std imports, import aliases, stdlib types and sibling modules.

use super::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    /// True when `name` refers to an imported `use std::…` runtime module (not a local variable).
    pub(in crate::codegen::rust) fn is_imported_runtime_std_module(&self, name: &str) -> bool {
        if self.runtime_std_module_imports.contains(name) {
            return true;
        }
        if let Some(original) = self.module_alias_map.get(name) {
            return self.runtime_std_module_imports.contains(original);
        }
        false
    }

    /// Path-dep import alias (`use dep::fn as alias` → bare `alias` at call sites).
    pub(in crate::codegen::rust) fn is_import_alias_cross_crate_call(
        &self,
        callee_name: &str,
    ) -> bool {
        !callee_name.contains("::") && self.import_fn_alias_map.contains_key(callee_name)
    }

    /// Bare `error` after `use std::log` → `log_mod::error` when that import uniquely provides it.
    ///
    /// A same-crate user free-fn with the exact bare name (`join` vs `strings::join`)
    /// shadows the imported runtime module — do not rewrite the lookup key.
    pub(in crate::codegen::rust) fn imported_runtime_qualified_callee(
        &self,
        func_name: &str,
    ) -> Option<String> {
        use crate::analyzer::stdlib_method_traits::unique_imported_runtime_callee_key;
        if let Some(local) = self.signature_registry.get_signature(func_name) {
            if !crate::codegen::rust::signature_promotion::signature_is_wj_std_stub_or_runtime_qualified(
                local,
            ) && !local.name.contains("::")
            {
                return None;
            }
        }
        let imports = &self.runtime_std_module_imports;
        unique_imported_runtime_callee_key(func_name, imports, &self.signature_registry)
            .or_else(|| {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| unique_imported_runtime_callee_key(func_name, imports, g))
            })
            .or_else(|| {
                unique_imported_runtime_callee_key(
                    func_name,
                    imports,
                    crate::analyzer::SignatureRegistry::stdlib(),
                )
            })
    }

    /// Module path (`audio::audio_mixer`) for the `.wj` file currently being emitted.
    // Used to disambiguate leaf-name type homonyms across sibling modules.
    pub(in crate::codegen::rust) fn current_caller_module_path(&self) -> Option<String> {
        let from_root = self.library_source_root.as_ref().and_then(|root| {
            if self.current_wj_file.as_os_str().is_empty() {
                None
            } else {
                crate::analyzer::type_collector::wj_file_to_module_path(root, &self.current_wj_file)
                    .map(|parts| parts.join("::"))
            }
        });
        if from_root.is_some() {
            return from_root;
        }
        // Fallback when multipass has not set `library_source_root` yet: use the
        // file stem so `audio_mixer.wj` still beats sibling `mixer.wj` for
        // `AudioChannel::new`.
        self.current_wj_file
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| *s != "mod" && !s.is_empty())
            .map(|s| s.to_string())
    }

    pub(crate) fn qualify_external_path_identifier(&self, name: &str) -> String {
        if self.extern_submodule_qualifiers.is_empty() || !name.contains("::") {
            return name.to_string();
        }
        let normalized = name.replace('.', "::");
        crate::codegen::rust::codegen_helpers::qualify_parent_child_external_path(
            &self.extern_submodule_qualifiers,
            &normalized,
        )
    }

    /// Rewrite `Request` / `Request::get` using import-driven stdlib type paths.
    ///
    /// Prefer modules the file actually `use`d (`std::net::Request`) over the global
    /// type→module map (`Request` → `http`), so associated calls don't collide.
    pub(crate) fn qualify_stdlib_type_identifier(&self, name: &str) -> String {
        let normalized = name.replace('.', "::");
        let (head, tail) = match normalized.split_once("::") {
            Some((h, t)) => (h, Some(t)),
            None => (normalized.as_str(), None),
        };
        if !head.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return name.to_string();
        }
        // P3.530: local `struct Url` after `use std::url` must not become
        // `windjammer_runtime::url::Url` (different fields).
        if self.user_declared_struct_names.contains(head) {
            return name.to_string();
        }
        let fq = self.fq_path_for_imported_stdlib_type(head).or_else(|| {
            self.stdlib_type_rust_paths
                .get(head)
                .cloned()
                .filter(|path| {
                    // Runtime `collections` only re-exports Rust std HashMap/HashSet —
                    // never rewrite those constructors to the runtime crate path.
                    !path.starts_with("windjammer_runtime::collections::")
                })
        });
        let Some(fq) = fq else {
            return name.to_string();
        };
        match tail {
            Some(rest) => format!("{fq}::{rest}"),
            None => fq,
        }
    }

    /// Drop `use windjammer_runtime::…::Url` when this unit declares `struct Url`.
    pub(crate) fn skip_user_shadowed_runtime_type_uses(&self, uses: &str) -> String {
        if self.user_declared_struct_names.is_empty() {
            return uses.to_string();
        }
        uses.lines()
            .filter(|line| {
                let trimmed = line.trim();
                let Some(path) = trimmed
                    .strip_prefix("use ")
                    .and_then(|s| s.strip_suffix(';'))
                else {
                    return true;
                };
                let Some(ty) = path.rsplit("::").next() else {
                    return true;
                };
                !(path.starts_with("windjammer_runtime::")
                    && self.user_declared_struct_names.contains(ty))
            })
            .map(|l| format!("{l}\n"))
            .collect()
    }

    /// Fully-qualified path for a PascalCase type exported by an imported WJ std module.
    pub(crate) fn fq_path_for_imported_stdlib_type(&self, type_name: &str) -> Option<String> {
        if self.struct_field_types.contains_key(type_name) {
            return None;
        }
        if self.runtime_std_module_imports.is_empty() {
            return None;
        }
        let registry = crate::analyzer::SignatureRegistry::stdlib();
        for module in &self.runtime_std_module_imports {
            // Rust-std overlays (`collections`, `cmp`, `ops`) keep bare names so
            // `use std::collections::HashMap` + `HashMap::new()` resolve without the
            // runtime re-export shim (`windjammer_runtime::collections::HashMap`).
            match crate::codegen::rust::stdlib_method_traits::classify_wj_std_import(module) {
                crate::codegen::rust::stdlib_method_traits::WjStdImportKind::Runtime {
                    rust_stem,
                } => {
                    let stem = rust_stem.as_str();
                    let under_module = registry
                        .runtime_exported_types_for_module(module)
                        .contains(&type_name);
                    let under_stem = stem != module.as_str()
                        && registry
                            .runtime_exported_types_for_module(stem)
                            .contains(&type_name);
                    if !(under_module || under_stem) {
                        continue;
                    }
                    return Some(format!("windjammer_runtime::{stem}::{type_name}"));
                }
                crate::codegen::rust::stdlib_method_traits::WjStdImportKind::RustStd
                | crate::codegen::rust::stdlib_method_traits::WjStdImportKind::Skip => {
                    continue;
                }
            }
        }
        None
    }
}
