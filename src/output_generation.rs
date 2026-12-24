//! Code generation and emitted Rust file writing for single-file compilation.

use anyhow::Result;
use colored::Colorize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::analyzer::{AnalyzedFunction, SignatureRegistry};
use crate::codegen;
use crate::component_analyzer;
use crate::file_compiler::ModuleCompiler;
use crate::inference::InferredBounds;
use crate::metadata::{metadata_function_sig_from_analyzer, ModuleMetadata};
use crate::parser;
use crate::project_paths;
// type_inference replaced by ir::numeric_bridge::UnifiedNumericInference
use crate::CompilationTarget;

/// `EarlySuccess` = Go / WASM component paths already wrote outputs.
pub(crate) enum MainCodegenOutcome {
    EarlySuccess,
    RustCode(String),
}

#[allow(clippy::too_many_arguments)] // Single entry point for full compile pipeline
pub(crate) fn generate_main_rust_code<'ast>(
    target: CompilationTarget,
    source_root: &Path,
    input_path: &Path,
    output_dir: &Path,
    module_compiler: &mut ModuleCompiler,
    is_multi_file_project: bool,
    program: &parser::Program<'ast>,
    analyzed: &[AnalyzedFunction<'ast>],
    signatures: &SignatureRegistry,
    analyzed_trait_methods: HashMap<String, HashMap<String, AnalyzedFunction<'ast>>>,
    inferred_bounds_map: HashMap<String, InferredBounds>,
    source: &str,
) -> Result<MainCodegenOutcome> {
    if target == CompilationTarget::Go {
        use codegen::backend::{CodegenConfig, Target};
        let config = CodegenConfig {
            target: Target::Go,
            output_dir: output_dir.to_path_buf(),
            ..Default::default()
        };

        let output = codegen::generate(program, Target::Go, Some(config))
            .map_err(|e| anyhow::anyhow!("Go codegen error: {}", e))?;

        let output_file = output_dir.join("main.go");
        std::fs::write(&output_file, &output.source)?;

        for (filename, content) in &output.additional_files {
            let file_path = output_dir.join(filename);
            std::fs::write(file_path, content)?;
        }

        return Ok(MainCodegenOutcome::EarlySuccess);
    }

    if target == CompilationTarget::Wasm {
        let mut comp_analyzer = component_analyzer::ComponentAnalyzer::new();
        let has_components = comp_analyzer.analyze(&program.items).is_ok()
            && comp_analyzer.all_components().next().is_some();

        if has_components {
            use codegen::backend::{CodegenConfig, Target};
            let config = CodegenConfig {
                target: Target::WebAssembly,
                output_dir: output_dir.to_path_buf(),
                ..Default::default()
            };

            let output = codegen::generate(program, Target::WebAssembly, Some(config))
                .map_err(|e| anyhow::anyhow!("Component codegen error: {}", e))?;

            let output_file = output_dir.join("lib.rs");
            std::fs::write(output_file, &output.source)?;

            for (filename, content) in &output.additional_files {
                let file_path = output_dir.join(filename);
                std::fs::write(file_path, content)?;
            }

            return Ok(MainCodegenOutcome::EarlySuccess);
        }

        let mut numeric_inference = crate::ir::numeric_bridge::UnifiedNumericInference::new();
        numeric_inference.set_source_root(source_root, &module_compiler.config.cache_root());
        numeric_inference.set_global_struct_field_types(&module_compiler.global_struct_field_types);
        numeric_inference.set_debug_source(source);
        numeric_inference.infer_program(program);

        if !numeric_inference.errors.is_empty() {
            crate::neprintln!(
                "🚨 Numeric type inference errors in {}:",
                input_path.display()
            );
            for error in &numeric_inference.errors {
                crate::neprintln!("  {}", error);
            }
            return Err(anyhow::anyhow!(
                "Type inference failed with {} error(s)",
                numeric_inference.errors.len()
            ));
        }

        let mut generator_signatures = module_compiler.global_signatures.clone();
        generator_signatures.merge(signatures);

        let is_crate_root_main = is_bin_entry(input_path, source_root, source);

        let mut generator = if is_multi_file_project && !is_crate_root_main {
            codegen::CodeGenerator::new_for_module(generator_signatures, target)
        } else {
            codegen::CodeGenerator::new(generator_signatures, target)
        };
        generator.set_config(module_compiler.config.clone());
        generator.set_numeric_inference(numeric_inference);
        generator.set_inferred_bounds(inferred_bounds_map);
        generator.set_analyzed_trait_methods(analyzed_trait_methods);
        generator.set_global_struct_field_types(module_compiler.global_struct_field_types.clone());
        generator.set_copy_types_registry(module_compiler.copy_structs_registry.clone());
        generator.set_global_signature_registry(std::sync::Arc::new(
            module_compiler.global_signatures.clone(),
        ));

        generator.set_source_file(input_path);
        generator.set_import_starts(
            module_compiler
                .import_starts(source_root)
                .of_file(input_path),
        );
        let output_file_path =
            project_paths::get_relative_output_path(source_root, input_path, output_dir)?;
        if let Some(parent) = output_file_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        generator.set_output_position(&output_file_path, output_dir, source_root);

        let auto_arena = generator.config.auto_arena;
        let result = crate::optimizer::run_with_auto_arena(auto_arena, &generator.generate_program(program, analyzed));
        let result = rewrite_bin_crate_imports(result, source_root, is_crate_root_main);

        generator.apply_self_receiver_upgrades(&mut module_compiler.global_signatures);
        module_compiler
            .global_signatures
            .merge(&generator.signature_registry);

        codegen::rust::source_map_align::write_if_enabled(module_compiler.config.emit_source_maps, input_path, source, &output_file_path, &result);

        return Ok(MainCodegenOutcome::RustCode(result));
    }

    // Rust target (and any non-Wasm non-Go path)
    let mut numeric_inference = crate::ir::numeric_bridge::UnifiedNumericInference::new();
    numeric_inference.set_source_root(source_root, &module_compiler.config.cache_root());
    numeric_inference.set_global_struct_field_types(&module_compiler.global_struct_field_types);
    numeric_inference.set_debug_source(source);
    numeric_inference.infer_program(program);

    if !numeric_inference.errors.is_empty() {
        crate::neprintln!(
            "🚨 Numeric type inference errors in {}:",
            input_path.display()
        );
        for error in &numeric_inference.errors {
            crate::neprintln!("  {}", error);
        }
        return Err(anyhow::anyhow!(
            "Numeric type inference failed with {} error(s)",
            numeric_inference.errors.len()
        ));
    }

    let mut generator_signatures = module_compiler.global_signatures.clone();
    generator_signatures.merge(signatures);
    let import_aliases =
        crate::codegen::rust::program_generation::collect_import_fn_alias_map(program);
    crate::codegen::rust::program_generation::install_import_alias_path_dep_signatures(
        &mut generator_signatures,
        &import_aliases,
    );
    let is_crate_root_main = is_bin_entry(input_path, source_root, source);
    let mut generator = if is_multi_file_project && !is_crate_root_main {
        codegen::CodeGenerator::new_for_module(generator_signatures, target)
    } else {
        codegen::CodeGenerator::new(generator_signatures, target)
    };
    generator.set_config(module_compiler.config.clone());
    generator.set_numeric_inference(numeric_inference);
    generator.set_inferred_bounds(inferred_bounds_map);
    generator.set_analyzed_trait_methods(analyzed_trait_methods);
    generator.set_global_struct_field_types(module_compiler.global_struct_field_types.clone());
    generator.set_copy_types_registry(module_compiler.copy_structs_registry.clone());
    let mut global_with_aliases = module_compiler.global_signatures.clone();
    crate::codegen::rust::program_generation::install_import_alias_path_dep_signatures(
        &mut global_with_aliases,
        &import_aliases,
    );
    generator.set_global_signature_registry(std::sync::Arc::new(global_with_aliases));

    // IR cutover: when any cutover flag is enabled, run the IR pipeline and
    // attach the IrModule so codegen can read from SafetyType.
    let run_ir_pipeline =
        !generator.ir_cutover.all_disabled() || generator.config.shadow_validate_strict;
    if run_ir_pipeline {
        let mut ir_pipeline = crate::ir::IrPipeline::new();
        // Same registry as codegen: path-dep ABI + import aliases overwrite
        // analyzer Owned stubs (`qs_get` → `wj_querystring::get`).
        let ir_module = ir_pipeline.lower_to_ir(analyzed, &generator.signature_registry, None);

        // Shadow validation: compare solver results against legacy analyzer.
        let shadow_result = crate::ir::shadow::validate_shadow_module(&ir_module, analyzed);
        if let Err(e) = crate::ir::shadow::finish_shadow_validation(
            &shadow_result,
            generator.config.shadow_validate_strict,
        ) {
            return Err(anyhow::anyhow!("{}", e));
        }

        // WJ-SEC-01: Check effect capabilities against wj.toml manifest (if present).
        if let Some(config_path) = find_wj_config(input_path) {
            if let Ok(config) = crate::config::WjConfig::load_from_file(&config_path) {
                if let Some(ref caps) = config.app_capabilities {
                    let allowed = caps.to_effect_set();
                    let violations = ir_module.check_capabilities(&allowed);
                    for v in &violations {
                        crate::neprintln!("{}: {}", "error".red().bold(), v.message,);
                    }
                    if !violations.is_empty() {
                        return Err(anyhow::anyhow!(
                            "Build failed: {} capability violation(s)",
                            violations.len()
                        ));
                    }
                }
            }
        }

        generator.set_ir_module(ir_module);
    }

    generator.set_source_file(input_path);
    generator.set_import_starts(
        module_compiler
            .import_starts(source_root)
            .of_file(input_path),
    );
    let output_file_path =
        project_paths::get_relative_output_path(source_root, input_path, output_dir)?;
    if let Some(parent) = output_file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    generator.set_output_position(&output_file_path, output_dir, source_root);

    let auto_arena = generator.config.auto_arena;
    let result = crate::optimizer::run_with_auto_arena(auto_arena, &generator.generate_program(program, analyzed));
    let result = rewrite_bin_crate_imports(result, source_root, is_crate_root_main);

    generator.apply_self_receiver_upgrades(&mut module_compiler.global_signatures);
    module_compiler
        .global_signatures
        .merge(&generator.signature_registry);

    codegen::rust::source_map_align::write_if_enabled(module_compiler.config.emit_source_maps, input_path, source, &output_file_path, &result);

    Ok(MainCodegenOutcome::RustCode(result))
}

/// The crate's binary entry: the root `main.wj`, or any other root-level file with its own `fn main` (a runner or
/// script that lives beside the library modules; it builds as its own `[[bin]]`).
fn is_bin_entry(input_path: &Path, source_root: &Path, source: &str) -> bool {
    input_path.parent() == Some(source_root)
        && (input_path.file_name().and_then(|n| n.to_str()) == Some("main.wj")
            || crate::module_system::module_graph::source_has_top_level_main(source))
}

fn rewrite_bin_crate_imports(code: String, source_root: &Path, is_crate_root_main: bool) -> String {
    if !is_crate_root_main {
        return code;
    }
    // Only rewrite when `wj.toml` / `game.toml` names the package. Directory-name
    // fallback invents `tmpXXXX` for tempfile integration trees; those builds are
    // verified as a single lib crate and must keep `use crate::`.
    let Some(lib_name) = crate::cargo_toml::infer_configured_package_name(source_root) else {
        return code;
    };
    let lib_name = lib_name.replace('-', "_");
    code.replace("use crate::", &format!("use {}::", lib_name))
}

#[allow(clippy::too_many_arguments)] // Mirrors `generate_main_rust_code` callers
pub(crate) fn write_single_file_outputs<'ast>(
    target: CompilationTarget,
    source_root: &Path,
    input_path: &Path,
    output_dir: &Path,
    module_compiler: &mut ModuleCompiler,
    is_multi_file_project: bool,
    program: &parser::Program<'ast>,
    signatures: &SignatureRegistry,
    rust_code: String,
) -> Result<(HashSet<String>, Vec<String>)> {
    let has_module_declarations = program
        .items
        .iter()
        .any(|item| matches!(item, parser::Item::Mod { items, .. } if items.is_empty()));

    let combined_code = if is_multi_file_project || has_module_declarations {
        rust_code
    } else {
        let module_code = module_compiler.get_compiled_modules().join("\n");
        if module_code.is_empty() {
            rust_code
        } else {
            format!("{}\n\n{}", module_code, rust_code)
        }
    };

    let output_file = project_paths::get_relative_output_path(source_root, input_path, output_dir)?;

    let is_lib_file = input_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s == "lib.wj")
        .unwrap_or(false);

    let is_output_subdirectory = {
        let components: Vec<_> = output_dir.components().collect();
        let mut found_src = false;
        for (i, component) in components.iter().enumerate() {
            if let std::path::Component::Normal(name) = component {
                if name.to_string_lossy() == "src" && i + 1 < components.len() {
                    found_src = true;
                    break;
                }
            }
        }
        found_src
    };

    if is_lib_file && is_output_subdirectory {
        crate::neprintln!(
            "⏭️  SKIPPING lib.rs generation in subdirectory: {}",
            output_dir.display()
        );
        crate::neprintln!("   lib.rs should only exist at crate root, not in subdirectories");
        return Ok((HashSet::new(), Vec::new()));
    }

    if let Some(parent) = output_file.parent() {
        std::fs::create_dir_all(parent)?;
    }

    crate::neprintln!(
        "📝 WRITING FILE: {} ({} bytes)",
        output_file.display(),
        combined_code.len()
    );
    if combined_code.is_empty() {
        crate::neprintln!("    🚨 WARNING: Writing EMPTY file!");
        crate::neprintln!("    rust_code length: check generator output");
    }

    {
        use std::io::Write;
        let mut file = std::fs::File::create(&output_file)?;
        file.write_all(combined_code.as_bytes())?;
        file.flush()?;

        crate::platform::finish_write(file, &output_file)?;
    }

    if target == CompilationTarget::Rust {
        let module_path = input_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");

        let mut meta = ModuleMetadata::new(module_path.to_string());

        for item in &program.items {
            match item {
                parser::Item::Function { decl, .. } => {
                    if let Some(sig) = signatures.get_signature(&decl.name) {
                        let mut meta_sig = metadata_function_sig_from_analyzer(sig, false, None);
                        crate::metadata::stamp_trait_method_flag(
                            signatures,
                            &decl.name,
                            &mut meta_sig,
                        );
                        meta.functions.insert(decl.name.clone(), meta_sig);
                    }
                }
                parser::Item::Impl { block, .. } => {
                    let type_name = &block.type_name;
                    for func_decl in &block.functions {
                        let full_name = format!("{}::{}", type_name, func_decl.name);
                        if let Some(sig) = signatures.get_signature(&full_name) {
                            let mut meta_sig = metadata_function_sig_from_analyzer(
                                sig,
                                true,
                                Some(type_name.clone()),
                            );
                            crate::metadata::stamp_trait_method_flag(
                                signatures,
                                &full_name,
                                &mut meta_sig,
                            );
                            meta.functions.insert(full_name, meta_sig);
                        }
                    }
                }
                parser::Item::Trait { decl, .. } => {
                    for method in &decl.methods {
                        let full_name = format!("{}::{}", decl.name, method.name);
                        if let Some(sig) = signatures.get_signature(&full_name) {
                            let mut meta_sig = metadata_function_sig_from_analyzer(
                                sig,
                                true,
                                Some(decl.name.clone()),
                            );
                            meta_sig.is_trait_method = true;
                            meta.functions.insert(full_name, meta_sig);
                        }
                    }
                }
                parser::Item::Struct { decl, .. } => {
                    let mut fields = std::collections::HashMap::new();
                    for field in &decl.fields {
                        fields.insert(
                            field.name.clone(),
                            ModuleMetadata::serialize_type(&field.field_type),
                        );
                    }
                    meta.structs.insert(decl.name.clone(), fields);
                }
                _ => {}
            }
        }

        let meta_path = crate::metadata::meta_cache_path(input_path, &module_compiler.config.cache_root());
        if let Some(parent) = meta_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let meta_json = serde_json::to_string_pretty(&meta)?;
        std::fs::write(&meta_path, &meta_json)?;

        crate::neprintln!(
            "📋 METADATA: {} ({} functions, {} structs)",
            meta_path.display(),
            meta.functions.len(),
            meta.structs.len()
        );
    }

    Ok((
        module_compiler.imported_stdlib_modules.clone(),
        module_compiler.external_crates.clone(),
    ))
}

/// Search upward from the source file to find a `wj.toml` configuration file.
fn find_wj_config(source_path: &Path) -> Option<std::path::PathBuf> {
    let mut dir = source_path.parent()?;
    loop {
        let candidate = dir.join("wj.toml");
        if candidate.exists() {
            return Some(candidate);
        }
        dir = dir.parent()?;
    }
}
