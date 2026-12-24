//! Top-level program emission: imports, items, FFI, implicit `use`, and import deduplication.

#![allow(clippy::collapsible_if)]
#![allow(clippy::collapsible_match)]

use crate::analyzer::*;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::*;
use crate::CompilationTarget;
use std::collections::HashMap;

fn use_path_first_segment_is_lang_root(seg: &str) -> bool {
    matches!(seg, "std" | "crate" | "super" | "self")
}

/// True when an emitted `use` line already binds `name` (`use crate::util::math;`, `use x as math;`):
/// a user module must shadow the runtime std module of the same name, never collide with it (E0252).
fn binds_name_locally(imports: &str, name: &str) -> bool {
    imports.lines().map(str::trim).any(|l| {
        let Some(path) = l.strip_prefix("pub use ").or_else(|| l.strip_prefix("use ")) else {
            return false;
        };
        let path = path.trim_end_matches(';').trim();
        let bound = match path.rsplit_once(" as ") {
            Some((_, alias)) => alias.trim(),
            None => path.rsplit("::").next().unwrap_or(path),
        };
        bound == name && !path.starts_with("windjammer_runtime::")
    })
}

/// Does `imports` already bring `module` in scope (runtime path, `module::`, `use module`, or a local binding)?
fn import_mentions_module(imports: &str, module: &str) -> bool {
    imports.contains(&format!("windjammer_runtime::{module}"))
        || imports.contains(&format!("{module}::"))
        || imports.contains(&format!("use {module}"))
        || binds_name_locally(imports, module)
}

fn is_fn_import_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
}

/// Parser stores `use http::{json_cors_error, ServerResponse}` as one segment
/// (`"http::{json_cors_error, ServerResponse}"`).
pub(super) fn parse_braced_use_segment(seg: &str) -> Option<(&str, Vec<&str>)> {
    let (module, rest) = seg.split_once("::{")?;
    let inner = rest.strip_suffix('}')?;
    if module.is_empty() {
        return None;
    }
    let names: Vec<&str> = inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    Some((module, names))
}

/// Same-name function imports: `use http::json_cors_error` and braced
/// `use http::{json_cors_error, ServerResponse}` → `json_cors_error` maps to
/// `http::json_cors_error` so defining-module refresh can overwrite importer stubs.
fn same_name_fn_imports_from_use_path(path: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if path.len() == 1 {
        if let Some((module, names)) = parse_braced_use_segment(&path[0]) {
            let first = module.split("::").next().unwrap_or(module);
            if !use_path_first_segment_is_lang_root(first) {
                for name in names {
                    if is_fn_import_name(name) {
                        out.push((name.to_string(), format!("{module}::{name}")));
                    }
                }
            }
        }
        return out;
    }
    if path.len() >= 2 {
        if let Some(last) = path.last() {
            if is_fn_import_name(last)
                && !path
                    .first()
                    .is_some_and(|seg| use_path_first_segment_is_lang_root(seg))
            {
                out.push((last.clone(), path.join("::")));
            }
        }
    }
    out
}

/// `use dep::fn as alias` / `use dep::fn` / braced sibling `use http::{fn, Type}`
/// → registry key for IR + call-site lookup.
pub fn collect_import_fn_alias_map(program: &Program<'_>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for item in &program.items {
        if let Item::Use {
            alias: Some(alias_name),
            path,
            ..
        } = item
        {
            if !path.is_empty() {
                map.insert(alias_name.clone(), path.join("::"));
            }
        }
        if let Item::Use {
            alias: None, path, ..
        } = item
        {
            for (name, qualified) in same_name_fn_imports_from_use_path(path) {
                map.insert(name, qualified);
            }
        }
    }
    map
}

/// Path-dep recovered ABI (`wj_querystring::get`, `key: &str`) must win under
/// import aliases (`qs_get`). Analyzer call-site stubs register `qs_get` as
/// Owned/Owned from the call itself — skipping that overwrite leaves IR
/// `expected` Owned and emits `"pretty".to_string()`.
pub fn install_import_alias_path_dep_signatures(
    registry: &mut SignatureRegistry,
    aliases: &HashMap<String, String>,
) {
    for (alias, qualified) in aliases {
        let Some(sig) = registry.get_signature(qualified).cloned() else {
            continue;
        };
        let path_dep_has_shared = sig
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|f| f.iter().any(|&x| x));
        if let Some(existing) = registry.get_signature(alias) {
            // P3.666: path-dep shared `&str` must overwrite analyzer Owned stubs
            // even when those stubs already carry all-false `emitted_rust_ref_params`
            // (`codegen_refreshed_beats_analysis_only` would otherwise keep them).
            if path_dep_has_shared
                && crate::codegen::rust::signature_promotion::shared_ref_emission_beats(
                    &sig, existing,
                )
            {
                registry.add_function(alias.clone(), sig);
                continue;
            }
            if path_dep_has_shared
                && !crate::codegen::rust::signature_promotion::shared_ref_emission_beats(
                    existing, &sig,
                )
            {
                registry.add_function(alias.clone(), sig);
                continue;
            }
            if crate::codegen::rust::signature_promotion::shared_ref_emission_beats(existing, &sig)
                || crate::codegen::rust::signature_promotion::defining_mixed_owned_emission_beats(
                    existing, &sig,
                )
                || (!path_dep_has_shared
                    && crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                        existing, &sig,
                    ))
            {
                continue;
            }
        }
        registry.add_function(alias.clone(), sig);
    }
}

/// Collect `use dep::fn as alias` from `program` and overwrite analyzer stubs.
pub fn install_program_import_alias_signatures(
    registry: &mut SignatureRegistry,
    program: &Program<'_>,
) {
    let aliases = collect_import_fn_alias_map(program);
    install_import_alias_path_dep_signatures(registry, &aliases);
}

impl<'ast> CodeGenerator<'ast> {
    fn dedupe_rust_import_lines(block: &str) -> String {
        let mut seen_private: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut seen_pub: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut seen_type_symbols_private: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut seen_type_symbols_pub: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut out_lines: Vec<String> = Vec::new();
        for line in block.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") {
                out_lines.push(line.to_string());
                continue;
            }
            if trimmed.starts_with("#[") {
                out_lines.push(line.to_string());
                continue;
            }
            let (is_pub, after_use) = if let Some(r) = trimmed.strip_prefix("pub use ") {
                (true, r)
            } else if let Some(r) = trimmed.strip_prefix("use ") {
                (false, r)
            } else {
                out_lines.push(line.to_string());
                continue;
            };
            let seen = if is_pub {
                &mut seen_pub
            } else {
                &mut seen_private
            };
            let seen_types = if is_pub {
                &mut seen_type_symbols_pub
            } else {
                &mut seen_type_symbols_private
            };
            let rest = after_use.trim().trim_end_matches(';').trim();
            if rest.contains("::*") {
                out_lines.push(line.to_string());
                continue;
            }
            if let Some(open) = rest.find("::{") {
                if let Some(close) = rest.rfind('}') {
                    let path_part = rest[..open].trim();
                    let inner = &rest[open + 3..close];
                    let mut kept: Vec<String> = Vec::new();
                    for part in inner.split(',') {
                        let p = part.trim();
                        if p.is_empty() {
                            continue;
                        }
                        let name = p.split(" as ").next().unwrap_or("").trim();
                        if name.is_empty() {
                            continue;
                        }
                        if seen_types.insert(name.to_string()) {
                            kept.push(p.to_string());
                        }
                    }
                    if kept.is_empty() {
                        continue;
                    }
                    let stmt = format!(
                        "{}use {}::{{{}}};",
                        if is_pub { "pub " } else { "" },
                        path_part,
                        kept.join(", ")
                    );
                    out_lines.push(stmt);
                    continue;
                }
            }
            // Dedupe PascalCase type symbols across single-path and braced imports (E0252). `use path::Trait as _;`
            // binds no name, so it never clashes: two dependencies' extension traits can share a name
            // (`GraphExt_optim` from each package's `optim` module) and every one of them is needed in scope.
            let binds_no_name = rest.ends_with(" as _");
            if let Some(last) = rest.rsplit("::").next().filter(|_| !binds_no_name) {
                if last.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && !seen_types.insert(last.to_string())
                {
                    continue;
                }
            }
            // Dedupe by full import path — not the last segment alone. Otherwise
            // `use windjammer_runtime::ffi` drops `use crate::ffi` (same trailing `ffi`).
            if seen.insert(rest.to_string()) {
                out_lines.push(line.to_string());
            }
        }
        out_lines.join("\n")
    }

    pub fn generate_program(
        &mut self,
        program: &Program<'ast>,
        analyzed: &[AnalyzedFunction<'ast>],
    ) -> String {
        let mut imports = String::new();
        let mut body = String::new();

        // PRE-PASS: Structs that transitively contain trait objects must not auto-derive Debug/Clone.
        // Must run before `collect_partial_eq_types` (which calls `infer_derivable_traits`).
        self.collect_trait_object_types(program);

        // PRE-PASS: Collect which custom types support PartialEq
        // This enables smart enum derive that only adds PartialEq if all variants support it
        self.collect_partial_eq_types(program);

        // PRE-PASS: local struct/enum names so `use std::url` does not import a
        // homonym (`Url`) that shadows the WJ type (P3.530), and the crate types this file imports.
        self.collect_declared_type_scope(program);

        // PRE-PASS: Module `const string` names — used for owned-String coercion at returns/match arms.
        for name in Self::stdlib_string_const_names() {
            self.module_string_consts.insert(name);
        }
        self.register_module_consts(program);

        // PRE-PASS: Collect types that implement Drop (cannot derive Copy, Rust E0184)
        for item in &program.items {
            if let Item::Impl { block, .. } = item {
                if block.trait_name.as_deref() == Some("Drop") {
                    self.types_with_drop.insert(block.type_name.clone());
                }
            }
        }

        // PRE-PASS: Collect structs that explicitly opt out of Copy via @derive() without Copy.
        // When a user writes @derive(Debug, Clone) without Copy, that's an intentional opt-out.
        for item in &program.items {
            if let Item::Struct { decl: s, .. } = item {
                let has_derive_without_copy = s.decorators.iter().any(|d| {
                    d.is(DecoratorKind::Derive) && !d.arguments.iter().any(|(_, arg)| {
                        matches!(arg, Expression::Identifier { name, .. } if name == "Copy")
                    })
                });
                if has_derive_without_copy {
                    self.non_copy_types_registry.insert(s.name.clone());
                }
            }
        }

        // PRE-PASS: Populate copy_types_registry for all structs/enums whose fields
        // are all Copy. Iterates until stable so transitive dependencies resolve
        // regardless of declaration order. Respects explicit non-Copy opt-outs.
        {
            let mut changed = true;
            while changed {
                changed = false;
                for item in &program.items {
                    match item {
                        Item::Struct { decl: s, .. } => {
                            if self.types_with_drop.contains(&s.name)
                                || self.non_copy_types_registry.contains(&s.name)
                            {
                                continue;
                            }
                            let all_types: Vec<&Type> = if let Some(ref tf) = s.tuple_fields {
                                tf.iter().collect()
                            } else {
                                s.fields.iter().map(|f| &f.field_type).collect()
                            };
                            let all_copy =
                                all_types.iter().all(|t| self.is_copy_type_with_registry(t));
                            if all_copy {
                                if self.copy_types_registry.insert(s.name.clone()) {
                                    changed = true;
                                }
                            } else if self.copy_types_registry.remove(&s.name) {
                                self.non_copy_types_registry.insert(s.name.clone());
                                changed = true;
                            }
                        }
                        Item::Enum { decl: e, .. } => {
                            let variants_copy = self.all_enum_variants_are_copy(&e.variants);
                            if variants_copy {
                                if self.copy_types_registry.insert(e.name.clone()) {
                                    changed = true;
                                }
                            } else if self.copy_types_registry.remove(&e.name) {
                                self.non_copy_types_registry.insert(e.name.clone());
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        self.register_local_non_copy_declarations(program); // and runtime `Row` / `Connection` stubs (non-Copy Rust)

        // Collect bound aliases first (bound Name = Trait + Trait)
        for item in &program.items {
            if let Item::BoundAlias { name, traits, .. } = item {
                self.bound_aliases.insert(name.clone(), traits.clone());
            }
        }

        // Collect struct definitions for implicit self support
        let mut struct_fields: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for item in &program.items {
            if let Item::Struct { decl: s, .. } = item {
                let field_names: Vec<String> = s.fields.iter().map(|f| f.name.clone()).collect();
                struct_fields.insert(s.name.clone(), field_names);
            }
        }

        // Pre-populate struct field types before any impl body emits so forward references
        // (`DialogCondition::evaluate` → `gs.inventory.has_item` when `GameState`/`Inventory`
        // appear later in the file) resolve receiver types and method signatures.
        for item in &program.items {
            if let Item::Struct { decl: s, .. } = item {
                let mut field_types = std::collections::HashMap::new();
                for field in &s.fields {
                    // Preserve Box layouts already applied via multipass global fields.
                    let ty = self
                        .struct_field_types
                        .get(&s.name)
                        .and_then(|m| m.get(&field.name))
                        .filter(|t| crate::codegen::rust::recursive_struct_layout::type_is_box(t))
                        .cloned()
                        .unwrap_or_else(|| field.field_type.clone());
                    field_types.insert(field.name.clone(), ty);
                }
                self.struct_field_types.insert(s.name.clone(), field_types);
            }
        }
        crate::codegen::rust::recursive_struct_layout::apply_recursive_struct_boxing(
            &mut self.struct_field_types,
        );

        // Track explicitly imported traits to avoid duplication with auto-imports
        let mut explicitly_imported_traits: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        // PRE-PASS: Collect import aliases so type_to_rust skips stdlib mappings
        // when the user has defined their own alias (e.g., `use std::collections::HashMap as Map`)
        self.imported_fn_names = crate::parser::use_imports::imported_paths(&program.items);
        for item in &program.items {
            if let Item::Use {
                alias: Some(alias_name),
                path,
                ..
            } = item
            {
                self.import_aliases.insert(alias_name.clone());
                if let Some(last_segment) = path.last() {
                    self.module_alias_map
                        .insert(alias_name.clone(), last_segment.clone());
                }
                if !path.is_empty() {
                    self.import_fn_alias_map
                        .insert(alias_name.clone(), path.join("::"));
                }
            }
            if let Item::Use {
                path, alias: None, ..
            } = item
            {
                // `use dep::fn` (no `as`): bare `fn(...)` call sites map to `dep::fn` for metadata.
                if path.len() >= 2 {
                    if let Some(last) = path.last() {
                        if last.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
                            if !path.first().is_some_and(|seg| matches!(seg.as_str(), "std" | "crate" | "super" | "self")) {
                                self.import_fn_alias_map
                                    .insert(last.clone(), path.join("::"));
                            }
                        }
                    }
                }
            }
            if let Item::Use { path, alias, .. } = item {
                // `use std::map::Map` → `use std::collections::HashMap as Map`; preserve alias in types.
                if alias.is_none()
                    && path.len() >= 3
                    && path.first().is_some_and(|p| p == "std")
                    && path.get(1).is_some_and(|p| p == "map")
                    && path.last().is_some_and(|p| p == "Map")
                {
                    self.import_aliases.insert("Map".to_string());
                }
                if path.first().is_some_and(|p| p == "std") {
                    if path.len() >= 2 {
                        let module = &path[1];
                        // Any lowercase `use std::foo` — import tracking, not a name list.
                        // Locals are never treated as modules (see `is_imported_runtime_std_module`).
                        if module
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_lowercase())
                        {
                            self.runtime_std_module_imports.insert(module.clone());
                        }
                        if module == "json" {
                            self.needs_serde_imports = true;
                        }
                    }
                } else if let Some(first) = path.first() {
                    if !matches!(first.as_str(), "crate" | "super" | "self") {
                        self.imported_path_roots.insert(first.clone());
                    }
                }
                // Track modules imported from `ffi` paths so calls through them
                // are wrapped in `unsafe {}` (e.g., `use engine::ffi::input` → input is FFI).
                if path.iter().any(|seg| seg == "ffi") {
                    if let Some(last) = path.last() {
                        self.ffi_module_aliases.insert(last.clone());
                    }
                }
            }
        }
        install_import_alias_path_dep_signatures(
            &mut self.signature_registry,
            &self.import_fn_alias_map,
        );

        // Check for stdlib modules that need special imports
        for item in &program.items {
            if let Item::Use { path, .. } = item {
                // Path is ["std", "json"] for "use std::json"
                let path_str = path.join("::");
                // If user already imports HashMap/HashSet from std::collections, mark them
                if path_str.contains("HashMap") {
                    self.needs_hashmap_import = true;
                }
                if path_str.contains("HashSet") {
                    self.needs_hashset_import = true;
                }
                self.note_imported_constant(path);
                // Track explicit std::ops imports to prevent duplication
                if let Some(trait_name) = path_str.strip_prefix("std::ops::") {
                    explicitly_imported_traits.insert(trait_name.to_string());
                }
                // Track explicit std::fmt imports to prevent duplication
                if let Some(trait_name) = path_str.strip_prefix("std::fmt::") {
                    explicitly_imported_traits.insert(trait_name.to_string());
                }
                // http, time, crypto modules don't need special imports (used directly)
            }
        }

        // When serde is available (project-level flag from use std::json),
        // ensure needs_serde_imports is set so auto-derived Serialize gets the import.
        if self.serde_available && !self.needs_serde_imports {
            let has_any_struct = program
                .items
                .iter()
                .any(|item| matches!(item, Item::Struct { .. }));
            if has_any_struct {
                self.needs_serde_imports = true;
            }
        }
        // Propagate: if this file uses serde, mark serde as available for auto-derive.
        if self.needs_serde_imports {
            self.serde_available = true;
        }

        // THE WINDJAMMER WAY: Auto-detect usage of common stdlib types and traits
        // Walk the AST properly to find HashMap/HashSet usage in types and expressions
        // (NOT debug text, which includes comments and causes false positives)
        {
            if !self.needs_hashmap_import
                && (Self::program_references_collection(program, "HashMap")
                    || Self::program_references_collection(program, "Map"))
            {
                self.needs_hashmap_import = true;
            }
            if !self.needs_hashset_import && Self::program_references_collection(program, "HashSet")
            {
                self.needs_hashset_import = true;
            }
        }

        for module in Self::collect_runtime_std_module_refs_from_program(
            program,
            &self.runtime_std_module_imports,
            &self.ffi_module_aliases,
        ) {
            self.runtime_std_module_imports.insert(module);
        }

        // Auto-detect operator trait implementations (impl Add, impl Sub, etc.)
        // and add the necessary std::ops imports (only if not already explicitly imported)
        for item in &program.items {
            if let Item::Impl { block, .. } = item {
                if let Some(ref trait_name) = block.trait_name {
                    // Skip if the user already has an explicit import for this trait
                    if explicitly_imported_traits.contains(trait_name.as_str()) {
                        continue;
                    }
                    if crate::type_classification::is_std_ops_trait(trait_name)
                        || matches!(trait_name.as_str(), "Display" | "Debug")
                    {
                        self.needs_trait_imports.insert(trait_name.clone());
                    }
                }
            }
        }

        self.note_operator_trait_imports_from_bounds(program, &explicitly_imported_traits);

        // Collect inline module names for self:: prefix generation in pub use
        self.inline_module_names.clear();
        for item in &program.items {
            if let Item::Mod { name, .. } = item {
                self.inline_module_names.insert(name.clone());
            }
        }

        // Generate explicit use statements
        let mut has_explicit_pub_use = false;
        for item in &program.items {
            if let Item::Use {
                path,
                alias,
                is_pub,
                ..
            } = item
            {
                if *is_pub {
                    has_explicit_pub_use = true;
                }
                let use_stmt = self.generate_use(path, alias.as_deref(), *is_pub);
                if !use_stmt.trim().is_empty() {
                    // Don't prepend pub - it's already in use_stmt
                    imports.push_str(&use_stmt);
                }
            }
        }

        // Auto-generate pub use re-exports for mod.rs files without explicit pub use.
        // When a mod.wj declares `pub mod submod` but no `pub use submod::Type`,
        // users expect `use crate::mymod::Type` to work. This requires re-exports.
        if self.is_output_mod_rs() && !has_explicit_pub_use {
            for item in &program.items {
                if let Item::Mod {
                    name,
                    is_public: true,
                    ..
                } = item
                {
                    // TDD FIX: Skip glob re-exports for test modules to avoid E0659 ambiguity
                    // Bug: Multiple test modules with same type names (e.g., PlayerState) cause
                    // "ambiguous name" errors when both are glob re-exported in lib.rs
                    // Root Cause: `pub use test_foo::*; pub use test_bar::*;` brings all types
                    // into scope, creating conflicts when type names overlap
                    // Fix: Test modules don't need glob re-exports - tests can use explicit imports
                    // like `use crate::test_foo::Type;` or `use super::test_foo::Type;`
                    let is_test_module = name.starts_with("test_");
                    if !is_test_module {
                        imports.push_str(&format!("pub use self::{}::*;\n", name));
                    }
                }
            }
        }

        // Generate const and static declarations
        for item in &program.items {
            match item {
                Item::Const { .. } | Item::Static { .. } => body.push_str(&self.generate_const_or_static_item(item)),
                // Type aliases that name user structs/enums must emit *after* those
                // definitions (P3.333 / `wj-sync` SharedInt = Shared<int>). Skip here;
                // emit in the post-struct pass below.
                Item::TypeAlias { .. } => {}
                Item::Macro {
                    doc_comment, expr, ..
                } => {
                    if let Some(doc) = doc_comment {
                        for line in doc.lines() {
                            body.push_str(&format!("// {}\n", line));
                        }
                    }
                    body.push_str(&self.generate_expression(expr));
                    body.push('\n');
                }
                _ => {}
            }
        }

        if !body.is_empty() {
            body.push('\n');
        }

        let impl_method_ids = impl_method_identities(program);
        let is_impl_method =
            |af: &AnalyzedFunction<'_>| impl_method_ids.contains(&fn_identity(&af.decl.name, &af.decl.body, af.decl.is_extern));

        // WJ AST formals for free functions (never overwritten by codegen refresh).
        // Include `extern fn` so wrappers that forward into owned FFI (`Vec` / Custom)
        // see AST-owned targets — previously externs were skipped and
        // `wj_ast_bare_owned_non_text_type` never matched FFI `Vec` formals.
        for analyzed_func in analyzed
            .iter()
            .filter(|af| !is_impl_method(af))
        {
            self.register_free_function_ast_formals(&analyzed_func.decl, Some(analyzed_func));
        }

        // Seed impl AST method formals before free-fn preregister so wrappers that
        // forward into builders (`render_grid` → `Tile::value_html`) see owned `string`
        // contracts during early Into decisions (P3.601). Full sibling preregister still
        // runs below after free fns so methods that call later free fns converge correctly.
        for item in &program.items {
            if let Item::Impl { block, .. } = item {
                for func in &block.functions {
                    self.register_impl_ast_method_formals(&block.type_name, func);
                }
            }
        }

        // Preregister free-function formals BEFORE impl *emission* so methods that call
        // later free fns (e.g. WalWriter::replay_all_records → replay_all) see converged
        // `&str` / borrowed contracts instead of stale owned stubs (regression-057/058/060).
        // Include `extern fn` so wrappers that forward into owned FFI see Owned registry
        // slots during the same generate_program pass.
        //
        // Multipass (like impl siblings): `resolve_token` → `bearer_token` demotion chains
        // need a second (and further) pass so callers see `&str` before any body emits
        // (P3.532 auth-api `profile` → `resolve_token`).
        let free_fns: Vec<&AnalyzedFunction<'_>> = analyzed
            .iter()
            .filter(|af| !is_impl_method(af))
            .collect();
        for _ in 0..4 {
            for analyzed_func in &free_fns {
                self.preregister_function_formals_in_registry(analyzed_func);
            }
        }

        // Preregister every impl type before any body emits (cross-type forward refs:
        // DialogCondition::evaluate → Inventory::has_item when Inventory is defined later).
        let mut impl_type_keys: std::collections::HashSet<(String, Option<String>)> =
            std::collections::HashSet::new();
        for item in &program.items {
            if let Item::Impl { block, .. } = item {
                impl_type_keys.insert((block.type_name.clone(), block.trait_name.clone()));
            }
        }
        for (type_name, trait_name) in impl_type_keys {
            let field_key = super::codegen_helpers::struct_decl_base_name(&type_name);
            if let Some(fields) = struct_fields
                .get(&type_name)
                .or_else(|| struct_fields.get(field_key))
            {
                self.current_struct_fields = fields.iter().cloned().collect();
            } else {
                self.current_struct_fields.clear();
            }
            self.preregister_all_impl_siblings_for_type_if_needed(
                &type_name,
                trait_name.as_deref(),
                analyzed,
            );
        }
        self.current_struct_fields.clear();

        // Generate structs, enums, and traits
        for item in &program.items {
            match item {
                Item::Struct { decl: s, .. } => {
                    body.push_str(&self.generate_struct(s));
                    body.push_str("\n\n");

                    // `@component` marks a UI component. (`@game` structs get their zero-value `Default` from the
                    // derive every all-default struct receives; a second impl conflicted with it, E0119.)
                    if s.decorators.iter().any(|d| d.is(DecoratorKind::Component)) {
                        body.push_str(&self.generate_component_impl(s));
                        body.push_str("\n\n");
                    }
                }
                Item::Enum { decl: e, .. } => {
                    body.push_str(&self.generate_enum(e));
                    body.push_str("\n\n");
                }
                Item::Trait { decl: t, .. } => {
                    body.push_str(&self.generate_trait_with_analysis(t, analyzed));
                    body.push_str("\n\n");
                }
                Item::Impl {
                    block: impl_block, ..
                } => {
                    // Set the struct name, fields, and method names for implicit self support
                    self.current_struct_name = Some(impl_block.type_name.clone());
                    let impl_field_key =
                        super::codegen_helpers::struct_decl_base_name(&impl_block.type_name);
                    if let Some(fields) = struct_fields
                        .get(&impl_block.type_name)
                        .or_else(|| struct_fields.get(impl_field_key))
                    {
                        self.current_struct_fields = fields.iter().cloned().collect();
                    } else {
                        self.current_struct_fields.clear();
                    }
                    self.current_impl_methods = analyzed
                        .iter()
                        .filter(|af| {
                            af.decl.parent_type.as_deref() == Some(impl_block.type_name.as_str())
                                && af.decl.impl_trait == impl_block.trait_name
                                && !af.decl.is_extern
                        })
                        .map(|af| af.decl.name.clone())
                        .collect();
                    for func in &impl_block.functions {
                        self.register_impl_ast_method_formals(&impl_block.type_name, func);
                    }
                    self.preregister_all_impl_siblings_for_type_if_needed(
                        &impl_block.type_name,
                        impl_block.trait_name.as_deref(),
                        analyzed,
                    );
                    self.in_impl_block = true;

                    body.push_str(&self.generate_impl(impl_block, analyzed));
                    body.push_str(&super::display_from_to_string::after_impl(impl_block, &program.items));

                    self.in_impl_block = false;
                    self.current_struct_name = None;
                    self.current_struct_fields.clear();
                    self.current_impl_methods.clear();
                    self.current_impl_instance_methods.clear();
                }
                Item::Mod {
                    name,
                    items,
                    is_public,
                    ..
                } => {
                    // THE WINDJAMMER WAY: In multi-file projects, NEVER inline modules
                    // Even if the AST has items (from cross-file trait inference),
                    // we should generate external declarations (mod name;)
                    // Inline modules are ONLY for single-file compilation

                    // CRITICAL FIX: Prioritize self.is_module over items.is_empty()
                    // During trait inference regeneration, items may be populated even for external modules
                    if self.is_module || items.is_empty() {
                        // External module declaration: mod math;
                        // Use this in multi-file projects (when is_module=true)
                        // OR when items is empty (explicit external mod)
                        if *is_public {
                            body.push_str(&format!("pub mod {};\n", name));
                        } else {
                            body.push_str(&format!("mod {};\n", name));
                        }
                    } else {
                        // Inline module: mod math { ... }
                        // ONLY used in single-file projects (when is_module=false AND items not empty)
                        if *is_public {
                            body.push_str(&format!("pub mod {} {{\n", name));
                        } else {
                            body.push_str(&format!("mod {} {{\n", name));
                        }

                        // Increase indentation for nested items
                        self.indent_level += 1;

                        // Generate all items inside the module
                        for item in items {
                            body.push_str(&self.indent());
                            body.push_str(&self.generate_inline_module_item(item, analyzed));
                        }

                        // Decrease indentation
                        self.indent_level -= 1;
                        body.push_str("}\n\n");
                    }
                }
                _ => {}
            }
        }

        // Type aliases after structs/enums/traits so `type SharedInt = Shared<i64>`
        // resolves (P3.333). Preserve source order among aliases.
        for item in &program.items {
            if let Item::TypeAlias {
                name,
                type_params,
                target,
                is_pub,
                ..
            } = item
            {
                let alias = self.generate_type_alias(name, type_params, target, *is_pub);
                body.push_str(&alias);
                body.push('\n');
            }
        }

        // Generate extern functions (FFI declarations)
        let extern_funcs: Vec<_> = analyzed
            .iter()
            .filter(|af| af.decl.is_extern && !is_impl_method(af))
            .collect();

        if !extern_funcs.is_empty() {
            body.push_str("extern \"C\" {\n");
            for extern_func in extern_funcs {
                body.push_str(&self.generate_extern_function(&extern_func.decl));
            }
            body.push_str("}\n\n");
        }

        // Generate top-level functions (skip impl methods and extern functions).
        // Emit `main` last; otherwise preserve WJ source order so defining callees
        // refresh `emitted_rust_ref_params` before forward call sites (join_path seed).
        let func_source_order: std::collections::HashMap<String, usize> = program
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                if let Item::Function { decl, .. } = item {
                    Some((decl.name.clone(), idx))
                } else {
                    None
                }
            })
            .collect();
        let mut top_level_funcs: Vec<_> = analyzed
            .iter()
            .filter(|af| {
                // Inline-module functions are emitted inside their module (identity, not name: a
                // top-level `take` and `a::take` are different functions).
                !is_impl_method(af) && af.module_path.is_empty()
                    && !af.decl.is_extern
                    && !(self.is_module && af.decl.name == "main")
            })
            .collect();
        top_level_funcs.sort_by(|a, b| match (a.decl.name.as_str(), b.decl.name.as_str()) {
            ("main", _) => std::cmp::Ordering::Greater,
            (_, "main") => std::cmp::Ordering::Less,
            _ => {
                let ia = func_source_order
                    .get(&a.decl.name)
                    .copied()
                    .unwrap_or(usize::MAX);
                let ib = func_source_order
                    .get(&b.decl.name)
                    .copied()
                    .unwrap_or(usize::MAX);
                ia.cmp(&ib)
            }
        });
        // Keep cross-file preregister entries (e.g. `types/key::keys_equal` → `&Key`) when
        // emitting later modules (`index/store` call sites). Per-file refresh below overwrites
        // only homonyms defined in this compilation unit.
        // Borrow-passthrough wrappers (`wrapper` → `process`) after defining callees.
        top_level_funcs.sort_by_key(|af| {
            af.decl.parameters.iter().any(|p| {
                p.name != "self"
                    && self.param_passed_to_borrowing_callee(
                        af.decl.body.as_slice(),
                        &p.name,
                        &af.decl,
                    )
            }) as u8
        });
        for _ in 0..4 {
            for analyzed_func in &top_level_funcs {
                self.select_ir_function_for(&analyzed_func.decl.name);
                self.prepare_codegen_environment_for_regular_function(analyzed_func);
            }
        }
        for analyzed_func in &top_level_funcs {
            self.select_ir_function_for(&analyzed_func.decl.name);
            self.preregister_function_formals_in_registry(analyzed_func);
        }
        for analyzed_func in top_level_funcs {
            body.push_str(&self.generate_function(analyzed_func));
            body.push_str("\n\n");
        }

        // Check for test decorators or test_ prefix functions (for test runtime import)
        let filename_str = self.current_wj_file.to_string_lossy();
        let is_test_file = filename_str.ends_with("_test.wj") || filename_str.contains("_test.wj");
        let has_test_functions = analyzed.iter().any(|af| {
            // Check for explicit decorators (@test, @property_test, @test_cases)
            let has_test_decorator =
                af.decl.decorators.iter().any(|d| {
                    d.is(DecoratorKind::Test) || d.is(DecoratorKind::PropertyTest) || d.is(DecoratorKind::TestCases)
                });

            // Check for implicit test_ prefix naming convention (only in test files)
            let has_test_prefix = is_test_file && af.decl.name.starts_with("test_");

            has_test_decorator || has_test_prefix
        });

        // `@test(setup=..., teardown=...)` emits `with_setup_teardown(...)` — auto-import it.
        let needs_setup_teardown = analyzed.iter().any(|af| {
            af.decl
                .decorators
                .iter()
                .any(|d| d.is(DecoratorKind::Test) && !d.arguments.is_empty())
        });

        // Check for property testing decorators and collect max parameter count
        let mut max_property_test_params = 0;
        for analyzed_func in analyzed {
            if analyzed_func
                .decl
                .decorators
                .iter()
                .any(|d| d.is(DecoratorKind::PropertyTest))
            {
                let param_count = analyzed_func.decl.parameters.len();
                if param_count > max_property_test_params {
                    max_property_test_params = param_count;
                }
            }
        }

        // Inject implicit imports if needed
        let mut implicit_imports = String::new();

        // Cross-module type references: only when we do NOT inject `use super::*` below.
        // Injected `use super::*` already pulls in sibling types re-exported from the parent `mod.rs`;
        // extra `use super::Type` lines are often wrong (Type lives in `super::other_module::Type`)
        // and duplicate globs (E0252). If the user already wrote `use super::*`, we also skip (see
        // `auto_super_type_import_paths`).
        let has_explicit_glob_imports = imports.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.ends_with("::*;") && !trimmed.starts_with("//")
        });
        // Parent `pub use a::*; pub use b::*;` makes `use super::*` pull an ambiguous
        // namespace (`deny(ambiguous_glob_imports)` under wasm). Prefer precise sibling
        // imports via `format_auto_super_type_imports` instead of a blanket glob.
        let parent_multi_glob = self.parent_module_has_multiple_glob_reexports();
        let will_inject_super_glob =
            self.is_module && !has_explicit_glob_imports && !parent_multi_glob;
        let auto_super_type_imports = if will_inject_super_glob {
            String::new()
        } else {
            self.format_auto_super_type_imports(program)
        };
        if !auto_super_type_imports.is_empty() {
            implicit_imports.push_str(&auto_super_type_imports);
        }

        let body_type_imports =
            self.format_body_inferred_custom_type_imports(&body, &imports, program);
        if !body_type_imports.is_empty() {
            implicit_imports.push_str(&body_type_imports);
        }

        // Add trait imports for inferred bounds
        if !self.needs_trait_imports.is_empty() {
            let mut sorted_traits: Vec<_> = self.needs_trait_imports.iter().collect();
            sorted_traits.sort();
            for trait_name in sorted_traits {
                match trait_name.as_str() {
                    "Display" | "Debug" => {
                        implicit_imports.push_str(&format!("use std::fmt::{};\n", trait_name));
                    }
                    "Clone" => {
                        // Clone is in prelude, no import needed
                    }
                    t if crate::type_classification::is_std_ops_trait(t) => {
                        implicit_imports.push_str(&format!("use std::ops::{};\n", trait_name));
                    }
                    "PartialEq" | "Eq" | "PartialOrd" | "Ord" => {
                        // These are in prelude, no import needed
                    }
                    "IntoIterator" | "Iterator" => {
                        // These are in prelude, no import needed
                    }
                    _ => {
                        // Custom trait, assume it's already in scope
                    }
                }
            }
        }

        if self.needs_wasm_imports {
            implicit_imports.push_str("use wasm_bindgen::prelude::*;\n");
        }
        if self.needs_web_imports {
            implicit_imports.push_str("use web_sys::*;\n");
        }
        if self.needs_js_imports {
            implicit_imports.push_str("use js_sys::*;\n");
        }
        if self.needs_serde_imports {
            implicit_imports.push_str("use serde::{Serialize, Deserialize};\n");
        }
        if self.needs_smallvec_import {
            implicit_imports.push_str("use smallvec::{SmallVec, smallvec};\n");
        }
        if self.needs_cow_import {
            implicit_imports.push_str("use std::borrow::Cow;\n");
        }
        if self.needs_write_import {
            implicit_imports.push_str("use std::fmt::Write;\n");
        }
        // Cross-crate types may emit `HashMap<..>` with no `use` in the .wj source: detect from the body.
        if !self.needs_hashmap_import
            && (body.contains("HashMap<") || body.contains("HashMap::"))
            && !imports.contains("HashMap")
        {
            self.needs_hashmap_import = true;
        }
        if !self.needs_hashset_import
            && (body.contains("HashSet<") || body.contains("HashSet::"))
            && !imports.contains("HashSet")
        {
            self.needs_hashset_import = true;
        }
        if self.needs_hashmap_import && !imports.contains("std::collections::HashMap") {
            implicit_imports.push_str("use std::collections::HashMap;\n");
        }
        if self.needs_hashset_import && !imports.contains("std::collections::HashSet") {
            implicit_imports.push_str("use std::collections::HashSet;\n");
        }

        for module in self.runtime_std_module_imports.iter() {
            if import_mentions_module(&imports, module) {
                continue;
            }
            // `std::map` / rustc std / WJ-only stubs must not invent `windjammer_runtime::{module}`.
            let use_line =
                match crate::codegen::rust::stdlib_method_traits::classify_wj_std_import(module) {
                    crate::codegen::rust::stdlib_method_traits::WjStdImportKind::Runtime {
                        rust_stem,
                    } => self.skip_user_shadowed_runtime_type_uses(
                        &crate::codegen::rust::stdlib_method_traits::format_runtime_std_use(
                            module, &rust_stem, None,
                        ),
                    ),
                    crate::codegen::rust::stdlib_method_traits::WjStdImportKind::RustStd
                    | crate::codegen::rust::stdlib_method_traits::WjStdImportKind::Skip => {
                        continue;
                    }
                };
            if !use_line.is_empty() && !implicit_imports.contains(&use_line) {
                implicit_imports.push_str(&use_line);
            }
        }

        // THE WINDJAMMER WAY: Auto-import sibling types in module directories
        // When compiling a multi-file project, each file in a module directory
        // should have access to sibling types re-exported by the parent mod.rs.
        // This prevents the need for explicit imports of types within the same module.
        // Example: quest/manager.rs gets `use super::*;` which imports QuestId, Quest, etc.
        // from quest/mod.rs's re-exports.
        // For root-level modules, `super` refers to the crate root (lib.rs), which is harmless.
        //
        // IMPORTANT: When the file has explicit glob imports (use crate::X::*), we must NOT
        // add `use super::*` because two glob imports bringing the same name into scope causes
        // Rust error E0659 ("ambiguous name"). For example, if mod.rs re-exports GizmoMode
        // from scene_view, and the file also has `use crate::gizmos::*` which exports its own
        // GizmoMode, both globs would bring GizmoMode into scope, making it ambiguous.
        // Don't inject `use super::*;` for the crate lib root (mod.rs that IS lib.rs).
        // super has no parent at the crate root → E0433.
        let is_lib_root = self.is_output_mod_rs()
            && self
                .current_output_file
                .parent()
                .map(|d| d.join("Cargo.toml").exists())
                .unwrap_or(false);
        if self.is_module && !has_explicit_glob_imports && !is_lib_root && !parent_multi_glob {
            implicit_imports.push_str("#[allow(unused_imports)]\nuse super::*;\n");
        }

        // TDD FIX: Auto-import test runtime for files with test functions
        // THE WINDJAMMER WAY: Files with @test decorators should auto-import test utilities
        // Bug: Test functions can't find assert_eq, assert_gt, etc.
        // Root Cause: Codegen doesn't auto-import windjammer_runtime::test::*
        // Fix: Check if module has ANY functions with @test/@property_test/@test_cases decorators
        // NOTE: Uses AST analysis, not filename (prevents false positives like "hashmap_test.wj")
        if has_test_functions {
            implicit_imports.push_str("use windjammer_runtime::test::*;\n");
        }

        if needs_setup_teardown {
            implicit_imports
                .push_str("use windjammer_runtime::setup_teardown::with_setup_teardown;\n");
        }

        // Add property testing imports if needed
        if max_property_test_params > 0 {
            // Import the specific property_test_with_genN functions needed
            for param_count in 1..=max_property_test_params {
                implicit_imports.push_str(&format!(
                    "use windjammer_runtime::property::property_test_with_gen{};\n",
                    param_count
                ));
            }
            // Add rand re-export from windjammer_runtime for random value generation in property tests
            implicit_imports.push_str("use windjammer_runtime::rand;\n");
        }

        // Add Tauri invoke helper for WASM target if needed
        let mut tauri_helper = String::new();
        if self.target == CompilationTarget::Wasm && self.needs_serde_imports {
            tauri_helper.push_str(r#"
// Tauri invoke helper for WASM
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn tauri_invoke_js(cmd: &str, args: JsValue) -> JsValue;
}

async fn tauri_invoke<T: serde::de::DeserializeOwned>(cmd: &str, args: serde_json::Value) -> Result<T, String> {
    let js_args = serde_wasm_bindgen::to_value(&args).map_err(|e| e.to_string())?;
    let result = tauri_invoke_js(cmd, js_args).await;
    serde_wasm_bindgen::from_value(result).map_err(|e| e.to_string())
}

"#);
        }

        let body = self.with_enumerable_runtime(body, &mut implicit_imports);
        // Combine: implicit imports + explicit imports + tauri helper + body
        let mut combined_imports = self.extension_trait_imports(program);
        if !implicit_imports.is_empty() {
            combined_imports.push_str(&implicit_imports);
        }
        if !imports.is_empty() {
            if !combined_imports.is_empty() {
                combined_imports.push('\n');
            }
            combined_imports.push_str(&imports);
        }
        let combined_imports = Self::prune_unused_runtime_type_imports(&Self::dedupe_rust_import_lines(&combined_imports), &body);

        let mut output = Self::checked_cast_macro(&body).to_string();
        if !combined_imports.is_empty() {
            output.push_str(&combined_imports);
        }
        if !tauri_helper.is_empty() {
            output.push('\n');
            output.push_str(&tauri_helper);
        }
        if !output.is_empty() && !body.is_empty() {
            output.push('\n');
        }
        output.push_str(&body);

        // Fail closed: missing signatures at module boundaries must not silently
        // fall back to name-based ownership guesses.
        let boundary_errors = self.boundary_signature_errors.borrow();
        if !boundary_errors.is_empty() {
            let joined = boundary_errors.join("; ");
            return format!("compile_error!({joined:?});\n{output}");
        }
        drop(boundary_errors);

        if self.config.emit_aosoa_hints {
            let hints = crate::codegen::rust::aosoa_transform::emit_aosoa_hints(program, analyzed);
            if !hints.is_empty() {
                output
                    .push_str("\n\n// --- Windjammer cache locality (WJ_EMIT_AOSOA_HINTS=1) ---\n");
                output.push_str(&hints);
            }
        }

        if let Some(report_path) = self.config.cache_locality_json.as_ref() {
            let json = crate::analyzer::cache_locality_json_report(analyzed);
            if let Err(e) = std::fs::write(report_path, json) {
                crate::neprintln!(
                    "windjammer: cache locality report failed to write {}: {}",
                    report_path.display(),
                    e
                );
            }
        }

        output
    }

    /// True when the parent `mod.wj` (or crate-root `mod.wj`) has two or more
    /// `pub use …::*` glob re-exports. Children that then inject `use super::*`
    /// inherit an ambiguous namespace and fail under `deny(ambiguous_glob_imports)`.
    fn parent_module_has_multiple_glob_reexports(&self) -> bool {
        let parent_mod_wj = self
            .current_wj_file
            .parent()
            .map(|dir| dir.join("mod.wj"))
            .filter(|p| p.is_file())
            .or_else(|| {
                self.library_source_root
                    .as_ref()
                    .map(|root| root.join("mod.wj"))
                    .filter(|p| p.is_file())
            });
        let Some(path) = parent_mod_wj else {
            return false;
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            return false;
        };
        let glob_reexports = content.lines().filter(|line| {
            let t = line.trim();
            !t.starts_with("//")
                && (t.starts_with("pub use ") || t.starts_with("use "))
                && (t.contains("::*") || t.ends_with("::*"))
        });
        glob_reexports.count() >= 2
    }

    /// `pub const FOO: string` names from `std/*.wj` (e.g. `mime::APPLICATION_JSON`).
    fn stdlib_string_const_names() -> std::collections::HashSet<String> {
        use std::collections::HashSet;
        use std::path::Path;

        let mut names = HashSet::new();
        let std_dir =
            crate::embedded_assets::materialize_or_warn(crate::embedded_assets::Asset::StdWj);
        let Some(std_dir) = std_dir else {
            return names;
        };

        fn scan_file(path: &Path, names: &mut HashSet<String>) {
            let Ok(content) = std::fs::read_to_string(path) else {
                return;
            };
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                let Some(rest) = trimmed
                    .strip_prefix("pub const ")
                    .or_else(|| trimmed.strip_prefix("const "))
                else {
                    continue;
                };
                let Some((name, ty_part)) = rest.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                let ty_part = ty_part.trim();
                if ty_part.starts_with("string") && !name.is_empty() {
                    names.insert(name.to_string());
                }
            }
        }

        fn scan_dir(dir: &Path, names: &mut HashSet<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let mod_wj = path.join("mod.wj");
                    if mod_wj.is_file() {
                        scan_file(&mod_wj, names);
                    }
                } else if path.extension().and_then(|s| s.to_str()) == Some("wj") {
                    scan_file(&path, names);
                }
            }
        }

        scan_dir(&std_dir, &mut names);
        names
    }

    /// A type declared in this file that did not reach Copy is non-Copy here, whatever a same-named type of another
    /// module is (a unit enum elsewhere must not make this file's struct Copy: rustc E0507 on an indexed element).
    fn register_local_non_copy_declarations(&mut self, program: &Program<'ast>) {
        for item in &program.items {
            let name = match item {
                Item::Struct { decl, .. } => &decl.name,
                Item::Enum { decl, .. } => &decl.name,
                _ => continue,
            };
            if !self.copy_types_registry.contains(name) {
                self.non_copy_types_registry.insert(name.clone());
            }
        }
        // Runtime `Row` / `Connection` stubs in std/*.wj are empty but map to non-Copy Rust types.
        self.apply_runtime_non_copy_type_overrides();
    }

    /// Remove empty WJ std stubs from `copy_types_registry` when runtime scan says non-`Copy`.
    fn apply_runtime_non_copy_type_overrides(&mut self) {
        let mut types: std::collections::HashSet<String> = self
            .signature_registry
            .runtime_non_copy_types()
            .map(str::to_string)
            .collect();
        if let Some(global) = &self.global_signature_registry {
            for ty in global.runtime_non_copy_types() {
                types.insert(ty.to_string());
            }
        }
        for ty in types {
            self.copy_types_registry.remove(&ty);
            self.non_copy_types_registry.insert(ty);
        }
    }

    /// The constants this file declares or imports, with those of them that are built at run time.
    fn register_module_consts(&mut self, program: &Program<'ast>) {
        if !self.library_consts_known {
            let external = std::mem::take(&mut self.computed_consts);
            self.computed_consts = crate::type_inference::computed_consts::computed_consts(std::slice::from_ref(program), external);
        }
        for item in &program.items {
            self.register_module_const_metadata(item);
        }
    }

    fn register_module_const_metadata(&mut self, item: &Item<'ast>) {
        match item {
            Item::Const {
                name, type_, value, ..
            }
            | Item::Static {
                name, type_, value, ..
            } => {
                self.module_const_types.insert(name.clone(), type_.clone());
                if crate::codegen::rust::types::is_windjammer_text_type(type_) {
                    if crate::type_inference::computed_consts::is_fixed_text(value) {
                        self.module_string_consts.insert(name.clone());
                    } else {
                        self.module_string_consts.remove(name);
                    }
                }
                // the bare name is this file's constant here, whatever another module calls its own
                if self.computed_consts.contains(&format!("{}::{name}", crate::type_inference::computed_consts::file_of(item))) {
                    self.computed_consts.insert(name.clone());
                } else {
                    self.computed_consts.remove(name);
                }
            }
            // `use rules::WORDS`, `use rules::{WORDS, N}`, `use rules::WORDS as W`: the name this file gives the constant
            Item::Use { .. } => {
                for (name, path) in crate::parser::use_imports::imported_paths(std::slice::from_ref(item)) {
                    let qualified = crate::type_inference::computed_consts::two_last_segments(&path);
                    let Some(type_) = self.module_const_types.get(qualified).cloned() else { continue };
                    if self.computed_consts.contains(qualified) {
                        self.computed_consts.insert(name.clone());
                        self.module_string_consts.remove(&name);
                    } else {
                        self.computed_consts.remove(&name);
                    }
                    self.module_const_types.insert(name, type_);
                }
            }
            Item::Mod { name: module, items, .. } => {
                for sub in items {
                    self.register_module_const_metadata(sub);
                    if let Item::Const { name, type_, .. } | Item::Static { name, type_, .. } = sub {
                        self.module_const_types.insert(format!("{module}::{name}"), type_.clone());
                        if self.computed_consts.contains(name) {
                            self.computed_consts.insert(format!("{module}::{name}"));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Identity of a function for "is this a method?" checks: (name, body address, extern). Matching on
/// the bare name silently dropped every free function that shared a name with any method.
fn fn_identity(name: &str, body: &[&Statement<'_>], is_extern: bool) -> (String, usize, bool) {
    (name.to_string(), body.first().map_or(0usize, |stmt| *stmt as *const _ as usize), is_extern)
}

/// Functions that belong to impl blocks / traits (also those of inline modules), so they are not
/// generated a second time as free functions.
fn impl_method_identities(program: &Program<'_>) -> std::collections::HashSet<(String, usize, bool)> {
    let mut ids = std::collections::HashSet::new();
    let nested = program.items.iter().filter_map(|i| match i {
        Item::Mod { name, items, .. } => Some(crate::analyzer::nested_mod_items::flatten_with_paths(name, items)),
        _ => None,
    });
    for item in program.items.iter().chain(nested.flatten().map(|(_, it)| it)) {
        match item {
            Item::Impl { block, .. } => {
                for func in &block.functions {
                    ids.insert(fn_identity(&func.name, &func.body, func.is_extern));
                }
            }
            Item::Trait { decl, .. } => {
                for method in &decl.methods {
                    ids.insert(fn_identity(&method.name, method.body.as_deref().unwrap_or(&[]), false));
                }
            }
            _ => {}
        }
    }
    ids
}

impl<'ast> CodeGenerator<'ast> {
    /// Operator traits named only in a bound, where clause or supertrait still need their `use std::ops::..`.
    fn note_operator_trait_imports_from_bounds(
        &mut self,
        program: &Program<'ast>,
        explicitly_imported_traits: &std::collections::HashSet<String>,
    ) {
            let mut named: Vec<&str> = Vec::new();
            fn walk<'a>(items: &'a [Item<'_>], named: &mut Vec<&'a str>) {
                for item in items {
                    match item {
                        Item::Trait { decl, .. } => {
                            named.extend(decl.supertraits.iter().map(String::as_str))
                        }
                        Item::Impl { block, .. } => {
                            for p in &block.type_params {
                                named.extend(p.bounds.iter().map(String::as_str));
                            }
                            for (_, bs) in &block.where_clause {
                                named.extend(bs.iter().map(String::as_str));
                            }
                        }
                        Item::Struct { decl, .. } => {
                            for p in &decl.type_params {
                                named.extend(p.bounds.iter().map(String::as_str));
                            }
                        }
                        Item::Mod { items, .. } => walk(items, named),
                        _ => {}
                    }
                }
            }
            walk(&program.items, &mut named);
            for bound in named {
                let base = bound.split('<').next().unwrap_or(bound);
                if crate::type_classification::is_std_ops_trait(base)
                    && !explicitly_imported_traits.contains(base)
                {
                    self.needs_trait_imports.insert(base.to_string());
                }
            }
    }

    /// `use std::f32::consts::PI`: the module `consts` declares constants, so the leaf is a value.
    fn note_imported_constant(&mut self, path: &[String]) {
        if let [.., module, leaf] = path {
            if crate::type_classification::is_std_constants_module(module) {
                self.imported_const_names.insert(leaf.clone());
            }
        }
    }
}

#[cfg(test)]
mod import_fn_alias_map_tests {
    use super::collect_import_fn_alias_map;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse_program(source: &'static str) -> crate::parser::Program<'static> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        parser.parse().expect("parse")
    }

    #[test]
    fn braced_sibling_fn_import_maps_to_module_qualified_key() {
        let program = parse_program(
            r#"
use http::{json_cors_error, ServerResponse}

pub fn missing_auth() {}
"#,
        );
        let map = collect_import_fn_alias_map(&program);
        assert_eq!(
            map.get("json_cors_error").map(String::as_str),
            Some("http::json_cors_error"),
            "braced sibling fn import must remap for defining-module ABI, got {map:?}"
        );
        assert!(
            !map.contains_key("ServerResponse"),
            "type imports must not be treated as fn aliases: {map:?}"
        );
    }

    #[test]
    fn unbraced_sibling_fn_import_still_maps() {
        let program = parse_program("use http::json_cors_error\npub fn f() {}\n");
        let map = collect_import_fn_alias_map(&program);
        assert_eq!(
            map.get("json_cors_error").map(String::as_str),
            Some("http::json_cors_error")
        );
    }
}

#[cfg(test)]
mod import_dedupe_tests {
    use super::CodeGenerator;

    #[test]
    fn anonymous_trait_imports_of_one_name_from_two_crates_are_both_kept() {
        let block = "use a::optim::GraphExt_optim as _;\nuse b::optim::GraphExt_optim as _;\nuse a::optim::GraphExt_optim as _;\n";
        let out = CodeGenerator::dedupe_rust_import_lines(block);
        assert_eq!(out, "use a::optim::GraphExt_optim as _;\nuse b::optim::GraphExt_optim as _;");
    }

    #[test]
    fn a_type_imported_twice_by_name_is_still_deduped() {
        let out = CodeGenerator::dedupe_rust_import_lines("use a::Graph;\nuse b::Graph;\n");
        assert_eq!(out, "use a::Graph;");
    }
}
