//! Single-file and multipass project build entry points.

use crate::analyzer::{Analyzer, SignatureRegistry};
use crate::codegen::rust::CodeGenerator;
use crate::metadata::{
    metadata_function_sig_from_analyzer, struct_name_from_method_key, CrateMetadata,
};
use crate::parser::ast::core::Item;
use crate::parser::ast::types::Type;
// Legacy float/int inference replaced by UnifiedNumericInference
use crate::CompilationTarget;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::cache_management::write_if_changed;
use super::dependency_resolution::{
    discover_wj_import_dependency_metadata, discover_wj_toml_path_dependency_metadata,
    metadata_roots_explicit_last, find_wj_files,
};
use super::salsa_library_build::build_library;
use crate::compiler_config::CompilerConfig;

/// Merge CLI `--metadata` with auto-discovered path-dep and import-based `metadata.json`
/// roots. Explicit CLI entries win when both define the same crate key.
fn merge_external_metadata_paths(
    build_path: &Path,
    external_metadata: &[(&str, &Path)],
) -> Result<HashMap<String, PathBuf>> {
    let mut external_paths = discover_wj_toml_path_dependency_metadata(build_path).map_err(anyhow::Error::msg)?;
    for (k, v) in discover_wj_import_dependency_metadata(build_path) {
        external_paths.entry(k).or_insert(v);
    }
    // ADR-0026: Rust crate signature surfaces (`rust/<crate>.wji`) as crate metadata
    for (k, v) in super::rust_surface_metadata::surface_metadata_paths(build_path) {
        external_paths.entry(k).or_insert(v);
    }
    for (name, p) in external_metadata {
        external_paths.insert(name.replace('-', "_"), (*p).to_path_buf());
    }
    Ok(external_paths)
}

/// Load `wj.toml` path-dep + import `metadata.json` into a signature registry
/// (bare + `crate_key::fn` aliases).
///
/// The compiler multipass already does this. The legacy ModuleCompiler path
/// (`wj build src --module-file` without `--library` / `--metadata`) did not, so
/// mixed formals (`require_nonempty(field: &str, value: String)`) were invisible
/// and call sites over-borrowed owned slots.
pub(crate) fn load_path_dep_signatures_into_registry(
    build_path: &Path,
    registry: &mut SignatureRegistry,
    analyzer: Option<&mut Analyzer>,
) -> Result<HashMap<String, PathBuf>> {
    let external_paths = merge_external_metadata_paths(build_path, &[])?;
    if !external_paths.is_empty() {
        crate::metadata::merge_external_crate_metadata_with_aliases(
            &external_paths,
            registry,
            analyzer,
        );
    }
    Ok(external_paths)
}

/// Check if a Type is Copy in single-file context (overrides stale metadata Copy).
fn is_type_copy_for_single_file_build(ty: &Type, analyzer: &Analyzer) -> bool {
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
        Type::String => false,
        Type::Vec(_) => false,
        Type::Array(inner, _) => is_type_copy_for_single_file_build(inner, analyzer),
        Type::Custom(name) | Type::Generic(name) => {
            crate::type_classification::is_copy_primitive(name) || analyzer.is_copy_struct(name)
        }
        Type::Option(inner) => is_type_copy_for_single_file_build(inner, analyzer),
        Type::Result(ok, err) => {
            is_type_copy_for_single_file_build(ok, analyzer)
                && is_type_copy_for_single_file_build(err, analyzer)
        }
        Type::Parameterized(name, _) => name != "Vec" && name != "HashMap",
        Type::Tuple(types) => types
            .iter()
            .all(|t| is_type_copy_for_single_file_build(t, analyzer)),
        Type::FunctionPointer { .. } => false,
        Type::Reference(_) | Type::MutableReference(_) => true,
        Type::RawPointer { .. } => true,
        _ => false,
    }
}

/// A local type is `Copy` only when its own fields are: a same-named type a peer's metadata calls `Copy` does not decide it.
fn keep_local_copy_types(analyzer: &mut Analyzer, program: &crate::parser::Program) {
    for item in &program.items {
        match item {
            Item::Struct { decl, .. } => {
                let struct_name = &decl.name;

                if analyzer.is_copy_struct(struct_name) {
                    let is_local_copy = decl.fields.is_empty()
                        || decl.fields.iter().all(|f| {
                            is_type_copy_for_single_file_build(&f.field_type, analyzer)
                        });

                    if !is_local_copy {
                        analyzer.unregister_copy_struct(struct_name);
                    }
                }
            }
            Item::Enum { decl, .. }
                if analyzer.is_copy_struct(&decl.name) => {
                    use crate::parser::ast::EnumVariantData;
                    let all_copy = decl.variants.iter().all(|v| match &v.data {
                        EnumVariantData::Unit => true,
                        EnumVariantData::Tuple(types) => types
                            .iter()
                            .all(|t| is_type_copy_for_single_file_build(t, analyzer)),
                        EnumVariantData::Struct(fields) => fields
                            .iter()
                            .all(|(_, ft)| is_type_copy_for_single_file_build(ft, analyzer)),
                    });
                    if !all_copy {
                        analyzer.unregister_copy_struct(&decl.name);
                    }
                }
            _ => {}
        }
    }
}

/// Build a Windjammer project - compiles .wj files to Rust.
pub fn build_project(
    path: &Path,
    output: &Path,
    target: CompilationTarget,
    enable_lint: bool,
) -> Result<()> {
    build_project_ext(path, output, target, enable_lint, false, &[])
}

/// Extended build with library mode and external crate metadata.
pub fn build_project_ext(
    path: &Path,
    output: &Path,
    target: CompilationTarget,
    enable_lint: bool,
    library: bool,
    external_metadata: &[(&str, &Path)],
) -> Result<()> {
    build_project_with_config(
        path,
        output,
        target,
        enable_lint,
        library,
        external_metadata,
        &CompilerConfig::default(),
    )
}

/// Build with an explicit [`CompilerConfig`] (built once at the driver edge).
pub fn build_project_with_config(
    path: &Path,
    output: &Path,
    target: CompilationTarget,
    enable_lint: bool,
    library: bool,
    external_metadata: &[(&str, &Path)],
    config: &CompilerConfig,
) -> Result<()> {
    let wj_files = crate::module_system::sources::build_inputs(path)?;
    if wj_files.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(output)?;

    let external_paths = merge_external_metadata_paths(path, external_metadata)?;

    let mut crate_metadata = CrateMetadata::new();

    let base_path = crate::project_paths::entry_root(path);
    let has_nested_structure = wj_files.iter().any(|f| {
        f.strip_prefix(base_path)
            .map(|r| r.components().count() > 1)
            .unwrap_or(false)
    });
    if wj_files.len() > 1 || (library && has_nested_structure) || super::lone_script_modules::is_lone_module_root(library, path, &wj_files) {
        return build_library(
            &wj_files,
            base_path,
            output,
            target,
            library,
            enable_lint,
            &external_paths,
            crate_metadata,
            config,
        );
    }

    let mut deferred_lint_errors: Vec<String> = Vec::new();
    let build = LoneBuild { path, output, target, enable_lint, library, external_metadata, external_paths: &external_paths, wj_files: &wj_files, config };
    let files = super::lone_script_modules::lone_script_files(path, &wj_files, library, config)?;
    let mut settling = super::settling::Settling::new(files, &config.cache_root());
    while let Some(file) = settling.next() {
        let result = build.generate(&file, &mut settling, &mut crate_metadata, &mut deferred_lint_errors);
        settling.finished(result);
    }
    settling.outcome()?;
    super::lone_script_modules::write_directory_module_files(path, &wj_files, output, library, config)?;

    if library && crate_metadata.has_entries() {
        super::write_crate_metadata_json(output, &crate_metadata)?;
    }

    let mod_rs_path = output.join("mod.rs");
    let lib_rs_path = output.join("lib.rs");
    if mod_rs_path.exists() {
        let content = std::fs::read_to_string(&mod_rs_path)?;
        let cleaned: String = content
            .lines()
            .filter(|line| {
                let t = line.trim();
                t != "use super::*;" && t != "#[allow(unused_imports)]"
            })
            .collect::<Vec<&str>>()
            .join("\n");
        write_if_changed(&lib_rs_path, &(cleaned + "\n"))?;
    }

    super::generate_cargo_manifests(path, output, target, false, config)?;

    let _ = super::cache_management::write_compiler_stamp(output);

    if !deferred_lint_errors.is_empty() {
        return Err(anyhow::anyhow!(
            "Rust leakage errors:\n{}",
            deferred_lint_errors.join("\n")
        ));
    }

    Ok(())
}

/// A build that generates its files one at a time: a lone file, with the modules it reaches.
struct LoneBuild<'a> {
    path: &'a Path,
    output: &'a Path,
    target: CompilationTarget,
    enable_lint: bool,
    library: bool,
    external_metadata: &'a [(&'a str, &'a Path)],
    external_paths: &'a std::collections::HashMap<String, std::path::PathBuf>,
    /// The files the build was given (`module_system::sources::build_inputs`), not the modules they reach.
    wj_files: &'a [std::path::PathBuf],
    config: &'a CompilerConfig,
}

impl LoneBuild<'_> {
    /// Generate `file` from what its peers' sidecars say, unless that is what it was last generated from.
    fn generate(
        &self,
        file: &Path,
        settling: &mut super::settling::Settling,
        crate_metadata: &mut CrateMetadata,
        deferred_lint_errors: &mut Vec<String>,
    ) -> Result<()> {
        let LoneBuild { path, output, target, library, config, external_metadata, .. } = *self;
        let (wj_files, external_paths) = (self.wj_files, self.external_paths);
        let source = std::fs::read_to_string(file)?;
        let (_parser, program) = super::lone_script_modules::parse_lone_script(file, &source, path, wj_files, library, config)?;
        let first_look = settling.first_round();
        if first_look {
            if let Err(e) = super::emit_parser_warnings(&_parser) {
                deferred_lint_errors.push(format!("{}", e));
            }
        }

        if library {
            crate::metadata::merge_file_skeleton_into_crate(crate_metadata, file, &program);
        }

        let mut analyzer = Analyzer::new();
        analyzer
            .check_forbidden_rust_patterns(&program)
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        if let Err(e) =
            crate::linter::rust_leakage::run_lint_if_enabled(self.enable_lint && first_look, file, &program)
        {
            deferred_lint_errors.push(e);
        }

        let mut global_signatures = SignatureRegistry::new();
        let file_parent = file.parent().unwrap_or(Path::new("."));
        let mut meta_roots: Vec<&Path> = vec![file_parent];
        let ancestor_roots = metadata_roots_explicit_last(file_parent, external_paths, external_metadata);
        let ancestor_root_refs: Vec<&Path> = ancestor_roots.iter().map(|p| p.as_path()).collect();
        meta_roots.extend_from_slice(&ancestor_root_refs);
        let facts = crate::metadata::merge_reached_peers_of_file(file, &config.cache_root(), &meta_roots, &program, settling.unwritten(), &mut global_signatures, &mut analyzer);
        if !settling.is_news(facts) {
            return Ok(());
        }
        // External deps: also register `crate_key::fn` aliases for qualified calls.
        if !external_paths.is_empty() {
            crate::metadata::merge_external_crate_metadata_with_aliases(
                external_paths,
                &mut global_signatures,
                Some(&mut analyzer),
            );
        }

        keep_local_copy_types(&mut analyzer, &program);

        let (_, first_pass_registry, _) = analyzer
            .analyze_program_with_global_signatures(&program, &global_signatures)
            .map_err(|e| anyhow::anyhow!("First-pass analysis error: {}", e))?;

        global_signatures.merge(&first_pass_registry);

        let copy_structs_list = analyzer.get_copy_structs();
        let copy_structs_set: HashSet<String> = copy_structs_list.into_iter().collect();

        let mut analyzer_pass2 = Analyzer::new_with_copy_structs(copy_structs_set);
        analyzer_pass2
            .check_forbidden_rust_patterns(&program)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (analyzed_functions, mut registry, _) = analyzer_pass2
            .analyze_program_with_global_signatures(&program, &global_signatures)
            .map_err(|e| anyhow::anyhow!("Second-pass analysis error: {}", e))?;

        let mut analyzer = analyzer_pass2;

        analyzer
            .infer_trait_signatures_from_impls(&program, &registry)
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        analyzer
            .register_trait_methods_in_registry(&analyzer.analyzed_trait_methods, &mut registry);
        crate::codegen::rust::call_signature_resolution::write_back_trait_owned_string_to_impls(
            &mut registry,
        );

        let mut numeric_inference = crate::ir::numeric_bridge::UnifiedNumericInference::new();
        if !external_paths.is_empty() {
            numeric_inference.set_external_crate_metadata_paths(external_paths);
            for (key, dir) in external_paths.iter() {
                crate::metadata::load_string_const_names(dir).iter().for_each(|name| numeric_inference.register_string_const(name));
                numeric_inference.add_external_crate_consts(key, crate::metadata::load_const_types_from_metadata(dir));
            }
        }
        numeric_inference.infer_program(&program);
        super::bail_on_inference_errors(&numeric_inference.errors, "Numeric", Some(file))?;

        let cross_crate_field_types =
            crate::metadata::load_merged_external_struct_fields(external_paths, None);

        let copy_registry: HashSet<String> = analyzer.get_copy_structs().into_iter().collect();
        let explicit_copy: HashSet<String> =
            analyzer.get_explicit_copy_structs().into_iter().collect();
        let mut codegen = if wj_files.iter().any(|f| f == file) { CodeGenerator::new(registry.clone(), target) } else { CodeGenerator::new_for_module(registry.clone(), target) };
        codegen.set_config(config.clone());
        codegen.set_global_signature_registry(std::sync::Arc::new(global_signatures.clone()));
        super::lone_script_modules::set_file(&mut codegen, file, path, wj_files, library, config)?;
        codegen.set_analyzed_trait_methods(analyzer.analyzed_trait_methods.clone());
        codegen.set_copy_types_registry(copy_registry);
        codegen.set_explicit_copy_types_registry(explicit_copy);
        codegen.set_numeric_inference(numeric_inference);
        super::apply_inferred_bounds_to_codegen(&mut codegen, &program);
        if !cross_crate_field_types.is_empty() {
            codegen.set_global_struct_field_types(cross_crate_field_types);
        }
        // Single-file builds skip compiling `std::` modules; still register their
        // struct/enum shapes so string→unit-enum field coercion works (HttpMethod).
        if let Ok(source_text) = std::fs::read_to_string(file) {
            let std_mods = super::library_copy_registry::stdlib_modules_from_source(&source_text);
            if !std_mods.is_empty() {
                let (std_fields, std_variants, std_paths) =
                    super::library_copy_registry::collect_stdlib_api_types_for_modules(
                        &std_mods,
                        config.stdlib_path.as_deref(),
                    );
                if !std_fields.is_empty() {
                    codegen.set_global_struct_field_types(std_fields);
                }
                if !std_variants.is_empty() {
                    codegen.set_global_enum_variant_types(std_variants);
                }
                if !std_paths.is_empty() {
                    codegen.set_stdlib_type_rust_paths(std_paths);
                }
            }
        }

        let output_file = if !wj_files.iter().any(|f| f == file) { super::lone_script_modules::declared_module_output(path, file, output, &mut codegen)? } else if wj_files.len() > 1 && library {
            let base_path = crate::project_paths::entry_root(path);
            let src_base =
                std::fs::canonicalize(base_path).unwrap_or_else(|_| base_path.to_path_buf());
            let output_file =
                crate::project_paths::resolve_wj_output_path(&src_base, file, output)?;
            super::ensure_output_parent_dir(&output_file)?;
            output_file
        } else if wj_files.len() == 1 {
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output");
            let flat_rs = || -> anyhow::Result<std::path::PathBuf> {
                let p = output.join(format!("{stem}.rs"));
                super::ensure_output_parent_dir(&p)?;
                Ok(p)
            };
            if library {
                // Standalone library transpile (test harness, single-file crates): always emit
                // under `output/` — do not mirror into the source tree beside the `.wj` file.
                flat_rs()?
            } else if let Some(root) = crate::project_paths::find_source_root(file) {
                match crate::project_paths::get_relative_output_path(root, file, output) {
                    Ok(p) => {
                        super::ensure_output_parent_dir(&p)?;
                        p
                    }
                    Err(_) => flat_rs()?,
                }
            } else {
                flat_rs()?
            }
        } else {
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output");
            output.join(format!("{}.rs", stem))
        };
        super::write_generated_rust_and_meta(
            &mut codegen,
            &program,
            &analyzed_functions,
            &output_file,
            file,
            analyzer.get_copy_structs(),
            target,
            &ancestor_roots,
            None,
        )?;

        if library {
            crate::metadata::carry_reexports(crate_metadata, std::slice::from_ref(&program), external_paths);
            let local_struct_names: HashSet<String> =
                program.items.iter().filter_map(|i| if let Item::Struct { decl, .. } = i { Some(decl.name.clone()) } else { None }).collect();
            // Prefer post-codegen signatures (have `emitted_rust_ref_params` after
            // formal demotion) — mirrors library_multipass metadata export.
            let post_codegen = &codegen.signature_registry;
            let mut local_keys: Vec<String> = crate_metadata.functions.keys().cloned().collect();
            if local_keys.is_empty() {
                for (name, _) in post_codegen.all_signatures() {
                    if post_codegen.is_trait_method_key(name) || registry.is_trait_method_key(name)
                    {
                        local_keys.push(name.clone());
                    } else if let Some(struct_name) = struct_name_from_method_key(name) {
                        if local_struct_names.contains(struct_name) {
                            local_keys.push(name.clone());
                        }
                    } else if !name.contains("::") {
                        local_keys.push(name.clone());
                    }
                }
                local_keys.sort();
                local_keys.dedup();
            }
            for name in local_keys {
                let sig = post_codegen
                    .get_signature(&name)
                    .or_else(|| registry.get_signature(&name));
                if let Some(sig) = sig {
                    let (is_associated, parent_type) =
                        if let Some(struct_name) = struct_name_from_method_key(&name) {
                            (true, Some(struct_name.to_string()))
                        } else {
                            (false, None)
                        };
                    let mut meta_sig =
                        metadata_function_sig_from_analyzer(sig, is_associated, parent_type);
                    crate::metadata::stamp_trait_method_flag(&registry, &name, &mut meta_sig);
                    crate::metadata::stamp_trait_method_flag(post_codegen, &name, &mut meta_sig);
                    crate_metadata.functions.insert(name, meta_sig);
                }
            }
        }
        Ok(())
    }
}

/// Shadow-mode name resolution over every `.wj` under `path` (optional hook; read-only, no
/// output, no effect on codegen). Files that fail to parse are skipped.
pub fn resolve_project_shadow(path: &Path) -> Result<crate::resolve::ResolveReport> {
    let files = find_wj_files(path)?;
    let root = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    let mut parsed = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        if let Ok((parser, program)) = super::parse_wj_source(f, &src) {
            parsed.push((crate::resolve::module_path_from_file(root, f), f.clone(), parser, program));
        }
    }
    let inputs: Vec<_> = parsed
        .iter()
        .map(|(m, f, _parser, p)| crate::resolve::ParsedFile::new(m.clone(), f.clone(), p))
        .collect();
    Ok(crate::resolve::resolve_program(&inputs).report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::OwnershipMode;
    use crate::metadata::{CrateMetadata, FunctionSignature};

    #[test]
    fn path_dep_module_file_load_keeps_mixed_owned_value_formal() {
        let tmp = tempfile::tempdir().unwrap();
        let dep = tmp.path().join("validate_gen");
        std::fs::create_dir_all(&dep).unwrap();
        let mut functions = HashMap::new();
        functions.insert(
            "require_nonempty".to_string(),
            FunctionSignature {
                params: vec!["Reference(String)".to_string(), "String".to_string()],
                formal_params: vec!["Reference(String)".to_string(), "String".to_string()],
                return_type: None,
                is_associated: false,
                parent_type: None,
                param_ownership: vec!["Borrowed".to_string(), "Owned".to_string()],
                emitted_rust_ref_params: Some(vec![true, false]),
                string_ref_string_formal_params: None,
                forwarding_borrow_params: None,
                has_self_receiver: false,
                is_extern: false,
                is_trait_method: false,
            },
        );
        let meta = CrateMetadata {
            functions,
            version: "0.1.0".to_string(),
            ..CrateMetadata::new()
        };
        std::fs::write(
            dep.join("metadata.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let app = tmp.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(
            app.join("wj.toml"),
            format!(
                "[package]\nname = \"todo_app\"\n\n[dependencies.validate_pkg]\npath = \"{}\"\npackage = \"validate_src\"\n",
                dep.display()
            ),
        )
        .unwrap();

        let mut registry = SignatureRegistry::new();
        let found = load_path_dep_signatures_into_registry(&app.join("src"), &mut registry, None).unwrap();
        assert!(
            found.contains_key("validate_pkg"),
            "expected path-dep discovery, got {found:?}"
        );

        let sig = registry
            .get_signature("require_nonempty")
            .or_else(|| registry.lookup_method("require_nonempty"))
            .or_else(|| registry.get_signature("validate_pkg::require_nonempty"))
            .expect("require_nonempty must be registered from path-dep metadata");
        assert_eq!(
            sig.param_ownership,
            vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
            "mixed formals: borrow field, own value"
        );
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[true, false][..])
        );
    }

    #[test]
    fn path_dep_generated_rs_without_metadata_recovers_str_formals() {
        let tmp = tempfile::tempdir().unwrap();
        let dep = tmp.path().join("wj_log_build");
        std::fs::create_dir_all(&dep).unwrap();
        std::fs::write(
            dep.join("lib.rs"),
            r#"
#[inline]
pub fn log_tagged(level: &str, tag: &str, message: &str) {}
pub fn parse_level(text: &str) -> Option<u8> { None }
"#,
        )
        .unwrap();

        let app = tmp.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(
            app.join("wj.toml"),
            format!(
                "[package]\nname = \"notes_app\"\n\n[dependencies.wj_log]\npath = \"{}\"\n",
                dep.display()
            ),
        )
        .unwrap();

        let mut registry = SignatureRegistry::new();
        let found = load_path_dep_signatures_into_registry(&app.join("src"), &mut registry, None).unwrap();
        assert!(
            found.contains_key("wj_log"),
            "expected generated-rs path-dep discovery, got {found:?}"
        );
        let sig = registry
            .get_signature("wj_log::log_tagged")
            .expect("wj_log::log_tagged from generated lib.rs");
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[true, true, true][..])
        );
    }

    #[test]
    fn notes_api_path_deps_recover_querystring_get_key_shared() {
        let app = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo parent")
            .join("windjammer-ecosystem/apps/wj-notes-api/src");
        if !app.exists() {
            return;
        }
        let mut registry = SignatureRegistry::new();
        let found = load_path_dep_signatures_into_registry(&app, &mut registry, None).unwrap();
        assert!(
            found.contains_key("wj_querystring"),
            "expected wj_querystring path-dep, got {found:?}"
        );
        let sig = registry
            .get_signature("wj_querystring::get")
            .expect("wj_querystring::get from build/lib.rs");
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[false, true][..]),
            "key must be shared &str: {sig:#?}"
        );
        assert_eq!(sig.param_ownership.get(1), Some(&OwnershipMode::Borrowed));
    }

    #[test]
    fn generated_rust_abi_overwrites_stale_owned_emitted_stub() {
        let tmp = tempfile::tempdir().unwrap();
        let dep = tmp.path().join("qs_build");
        std::fs::create_dir_all(&dep).unwrap();
        std::fs::write(
            dep.join("lib.rs"),
            "pub fn get(query: String, key: &str) -> Option<String> { None }\n",
        )
        .unwrap();
        let mut registry = SignatureRegistry::new();
        registry.add_function(
            "qs_pkg::get".to_string(),
            crate::analyzer::FunctionSignature {
                name: "get".to_string(),
                param_types: vec![Type::String, Type::String],
                formal_param_types: vec![Type::String, Type::String],
                param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
                return_type: Some(Type::Option(Box::new(Type::String))),
                return_ownership: OwnershipMode::Owned,
                has_self_receiver: false,
                is_extern: false,
                emitted_rust_ref_params: Some(vec![false, false]),
                string_ref_string_formal_params: None,
                field_extract_params: None,
                forwarding_borrow_params: None,
            },
        );
        crate::metadata::merge_external_crate_metadata_with_aliases(
            &HashMap::from([("qs_pkg".to_string(), dep)]),
            &mut registry,
            None,
        );
        let sig = registry
            .get_signature("qs_pkg::get")
            .expect("generated ABI");
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[false, true][..]),
            "lib.rs `key: &str` must overwrite stale emitted[false, false]: {sig:#?}"
        );
        assert_eq!(sig.param_ownership.get(1), Some(&OwnershipMode::Borrowed));
    }

    #[test]
    fn import_alias_path_dep_abi_overwrites_analyzer_owned_stub() {
        let app = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo parent")
            .join("windjammer-ecosystem/apps/wj-notes-api/src");
        if !app.exists() {
            return;
        }
        let mut registry = SignatureRegistry::new();
        load_path_dep_signatures_into_registry(&app, &mut registry, None).unwrap();
        let stub = crate::analyzer::FunctionSignature {
            name: "qs_get".to_string(),
            param_types: vec![Type::String, Type::String],
            formal_param_types: vec![Type::String, Type::String],
            param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
            return_type: Some(Type::Option(Box::new(Type::String))),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        };
        registry.add_function("qs_get".to_string(), stub);
        let mut aliases = HashMap::new();
        aliases.insert("qs_get".to_string(), "wj_querystring::get".to_string());
        crate::codegen::rust::program_generation::install_import_alias_path_dep_signatures(
            &mut registry,
            &aliases,
        );
        let sig = registry
            .get_signature("qs_get")
            .expect("alias must keep a signature");
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[false, true][..]),
            "path-dep ABI must overwrite analyzer Owned stub: {sig:#?}"
        );
        assert_eq!(
            sig.param_ownership.get(1),
            Some(&OwnershipMode::Borrowed),
            "key must stay Borrowed after alias overwrite"
        );
    }
}
