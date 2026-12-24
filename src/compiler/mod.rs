//! Compiler module — builds Windjammer projects for the CLI and integration tests.
//!
//! Submodules split orchestration (`compilation_pipeline`), filesystem and dep metadata
//! (`dependency_resolution`), incremental output handling (`cache_management`), Copy registry
//! (`library_copy_registry`), and the large multipass library path (`library_multipass`).

pub mod cache_management;
mod compilation_pipeline;
mod converged_module_signatures;
mod declaration_stub_registry;
mod dependency_resolution;
mod path_dep_metadata;
pub mod incremental;
mod library_codegen_inputs;
mod library_copy_registry;
mod lone_script_modules;
mod module_reexports;
mod restored_module_signatures;
mod value_formal_fixed_point;
pub(crate) mod rust_surface_metadata;
pub mod library_multipass;
pub mod multipass_bare_pass_demotion;
mod salsa_library_build;
mod std_stubs;

pub use cache_management::write_if_changed;
pub(crate) use compilation_pipeline::load_path_dep_signatures_into_registry;
pub use compilation_pipeline::{
    build_project, build_project_ext, build_project_with_config, resolve_project_shadow,
};

use crate::parser::ast::core::Item;
use anyhow::Result;

/// Detect whether a parsed program is a GPU shader file (@vertex, @fragment, @compute).
pub fn is_shader_file(program: &crate::parser::Program) -> bool {
    let registry = crate::decorator_registry::DecoratorRegistry::new();
    for item in &program.items {
        if let Item::Function { decl, .. } = item {
            for decorator in &decl.decorators {
                if registry.is_gpu_decorator(&decorator.name) {
                    return true;
                }
            }
        }
    }
    false
}

/// Bail with a formatted error if a type inference pass produced errors.
/// `kind` is "Float" or "Int", `context` is an optional file path for single-file mode.
pub(crate) fn bail_on_inference_errors(
    errors: &[String],
    kind: &str,
    context: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    if errors.is_empty() {
        return Ok(());
    }
    for error in errors {
        if let Some(path) = context {
            crate::neprintln!("{} inference error in {}: {}", kind, path.display(), error);
        } else {
            crate::neprintln!("{} inference error: {}", kind, error);
        }
    }
    let ctx = context
        .map(|p| format!(" in {}", p.display()))
        .unwrap_or_default();
    Err(anyhow::anyhow!(
        "{} type inference failed{}: {} error(s)",
        kind,
        ctx,
        errors.len()
    ))
}

/// Generate Cargo.toml and/or wasm manifest for the output directory.
/// Resolves `source_dir` from `input_path` (file → parent, dir → as-is).
/// When `clean_nested` is true, removes stale nested Cargo.toml files first.
pub(crate) fn generate_cargo_manifests(
    input_path: &std::path::Path,
    output: &std::path::Path,
    target: crate::CompilationTarget,
    clean_nested: bool,
    config: &crate::compiler_config::CompilerConfig,
) -> anyhow::Result<()> {
    let source_dir = crate::project_paths::entry_root(input_path);
    if target == crate::CompilationTarget::Rust {
        if clean_nested {
            cache_management::clean_nested_cargo_toml(output);
        }
        crate::cargo_toml::generate_single_file_cargo_toml_with_config(
            output, source_dir, target, config,
        )?;
    }
    if target == crate::CompilationTarget::Wasm {
        crate::cargo_toml::generate_wasm_cargo_toml_with_config(output, source_dir, config)?;
    }
    Ok(())
}

/// Parse a `.wj` source string into a `(Parser, Program)` pair.
///
/// Returns both the parser (which owns the AST arenas) and the program.
/// The caller must keep the `Parser` alive as long as the `Program` is used,
/// since `Program` references borrow from the parser's arenas.
pub(crate) fn parse_wj_source(
    file: &std::path::Path,
    source: &str,
) -> anyhow::Result<(crate::parser::Parser, crate::parser::Program<'static>)> {
    let mut lexer = crate::lexer::Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = crate::parser::Parser::new_with_source(
        tokens,
        file.to_string_lossy().to_string(),
        source.to_string(),
    );
    let program = parser
        .parse()
        .map_err(|e| anyhow::anyhow!("Parse error in {}: {}", file.display(), e))?;
    Ok((parser, program))
}

/// Emit parser warnings/errors to stderr. Returns `Err` if any diagnostic is an error.
pub(crate) fn emit_parser_warnings(parser: &crate::parser::Parser) -> Result<()> {
    let mut has_errors = false;
    for w in parser.warnings() {
        // a coded syntax diagnostic with a fix (`mut self`): the same one `wj check` reports, in the same layout
        if let Some(text) = w.file.as_deref().and_then(|f| crate::error_mapper::render_syntax_warning(f, &w.message, w.line.unwrap_or(1), w.column.unwrap_or(1))) {
            crate::neprint!("{text}");
            has_errors = true;
            continue;
        }
        let level = if w.is_error { "error" } else { "warning" };
        crate::neprintln!(
            "{}: {} [{}:{}:{}]",
            level,
            w.message,
            w.file.as_deref().unwrap_or("<unknown>"),
            w.line.unwrap_or(0),
            w.column.unwrap_or(0),
        );
        if w.is_error {
            has_errors = true;
        }
    }
    if has_errors {
        anyhow::bail!("Rust leakage errors detected -- see diagnostics above");
    }
    Ok(())
}

/// Ensure the parent directory of an output file exists.
pub(crate) fn ensure_output_parent_dir(output_file: &std::path::Path) -> anyhow::Result<()> {
    if let Some(parent) = output_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Generate the final Rust code, apply self-receiver upgrades, write the output,
/// and emit `.wj.meta` metadata when targeting Rust.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_generated_rust_and_meta<'ast>(
    codegen: &mut crate::codegen::rust::CodeGenerator<'ast>,
    program: &crate::parser::Program<'ast>,
    analyzed_functions: &[crate::analyzer::AnalyzedFunction<'ast>],
    output_file: &std::path::Path,
    source_file: &std::path::Path,
    copy_structs: Vec<String>,
    target: crate::CompilationTarget,
    dep_roots: &[std::path::PathBuf],
    dep_epoch: Option<u64>,
) -> anyhow::Result<()> {
    attach_ir_module_if_missing(codegen, program, analyzed_functions);
    let auto_arena = codegen.config.auto_arena;
    let rust_code = crate::optimizer::run_with_auto_arena(auto_arena, &codegen.generate_program(program, analyzed_functions));
    let mut registry = std::mem::take(&mut codegen.signature_registry);
    codegen.apply_self_receiver_upgrades(&mut registry);
    codegen.signature_registry = registry;
    cache_management::write_if_changed(output_file, &rust_code)?;
    if target == crate::CompilationTarget::Rust {
        let source = std::fs::read_to_string(source_file)?;
        crate::codegen::rust::source_map_align::write_if_enabled(
            codegen.config().emit_source_maps,
            source_file,
            &source,
            output_file,
            &rust_code,
        );
        let fingerprint = Some(if let Some(epoch) = dep_epoch {
            incremental::compute_fingerprint_with_dep_epoch_and_output(&source, epoch, &rust_code)
                .into()
        } else {
            incremental::compute_fingerprint_with_output(&source, dep_roots, &rust_code).into()
        });
        crate::metadata::emit_module_meta_for_file_with_fingerprint(
            source_file,
            &codegen.config.cache_root(),
            program,
            &codegen.signature_registry,
            copy_structs,
            fingerprint,
        );
    }
    Ok(())
}

/// Serialize and incrementally write `CrateMetadata` as `metadata.json` in the output dir.
pub(crate) fn write_crate_metadata_json(
    output: &std::path::Path,
    metadata: &crate::metadata::CrateMetadata,
) -> anyhow::Result<()> {
    let metadata_path = output.join("metadata.json");
    // Which of its types the generated crate derives `Serialize` for: dependents' derive inference reads it.
    let mut metadata = metadata.clone();
    let derives = crate::metadata::type_derives::type_serde_derives_in_dir(output);
    // Its own types, plus the dependency types it re-exports (`metadata::carry_reexports`).
    let mut serde_types = crate::metadata::type_derives::serde_type_names(&derives);
    serde_types.extend(metadata.serde_types.take().unwrap_or_default());
    serde_types.sort();
    serde_types.dedup();
    metadata.serde_types = Some(serde_types);
    // Its own declared types, plus the dependency types it re-exports.
    let mut declared = crate::metadata::type_derives::declared_type_names_in_dir(output);
    declared.extend(metadata.declared_types.take().unwrap_or_default());
    declared.sort();
    declared.dedup();
    metadata.declared_types = Some(declared);
    metadata.extension_traits = crate::metadata::extension_traits::extension_traits_in_dir(output);
    let metadata_json = serde_json::to_string_pretty(&metadata)?;
    cache_management::write_if_changed(&metadata_path, &metadata_json)?;
    Ok(())
}


/// IR cutover: attach the solved IR module when the caller has not (the multipass library path
/// attaches per-file IR itself). Without it codegen falls back to analyzer data and the semantic
/// facts (NUM-DEFAULT-INT, last_use) are invisible to single-file builds.
fn attach_ir_module_if_missing<'ast>(
    codegen: &mut crate::codegen::rust::CodeGenerator<'ast>,
    program: &crate::parser::Program<'ast>,
    analyzed: &[crate::analyzer::AnalyzedFunction<'ast>],
) {
    if !codegen.ir_module_functions.is_empty() || codegen.config().ir_cutover.all_disabled() {
        return;
    }
    // Field types for the solver: cross-module structs (already on the generator) plus this file's own.
    let mut fields = codegen.struct_field_types.clone();
    fields.extend(crate::type_inference::struct_field_registry::local_struct_field_table(program));
    // In rounds, as a library build: callers read their callees' solved value-formal and receiver modes.
    let copy_types = codegen.copy_types_registry.clone();
    let ir_module =
        value_formal_fixed_point::lower_program_to_fixed_point(program, analyzed, &mut codegen.signature_registry, &fields, &copy_types);
    codegen.set_ir_module(ir_module);
}

/// Collect inferred bounds from a program and apply them to the code generator.
pub(crate) fn apply_inferred_bounds_to_codegen<'ast>(
    codegen: &mut crate::codegen::rust::CodeGenerator<'ast>,
    program: &crate::parser::Program<'ast>,
) {
    let inferred_bounds_map = crate::inference::collect_inferred_bounds(&program.items);
    codegen.set_inferred_bounds(inferred_bounds_map);
}

/// Remove `Item::Mod` entries whose names are in `filtered_modules` before codegen.
pub fn strip_filtered_mod_items<'ast>(
    items: Vec<crate::parser::ast::core::Item<'ast>>,
    filtered_modules: &std::collections::HashSet<String>,
) -> Vec<crate::parser::ast::core::Item<'ast>> {
    if filtered_modules.is_empty() {
        return items;
    }
    items
        .into_iter()
        .filter(|item| {
            if let crate::parser::ast::core::Item::Mod { name, .. } = item {
                !filtered_modules.contains(name)
            } else {
                true
            }
        })
        .collect()
}
