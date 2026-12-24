//! Crate-wide inputs the library multipass hands each file's code generator.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::CodeGenerator;
use crate::CompilationTarget;
use std::collections::HashSet;

/// Stdlib field/enum shapes + FQ Rust paths (`HttpMethod` -> `windjammer_runtime::http::HttpMethod`) so string -> unit-enum
/// coercion works even when the cargo-test binary's exe-relative std lookup fails mid-session, and so sibling imports
/// alone resolve without E0433.
pub(super) fn apply_stdlib_api_types(
    codegen: &mut CodeGenerator<'_>,
    needed_stdlib_modules: &HashSet<String>,
    config: &crate::compiler_config::CompilerConfig,
) {
    if needed_stdlib_modules.is_empty() {
        return;
    }
    let (std_fields, std_variants, std_paths) = super::library_copy_registry::collect_stdlib_api_types_for_modules(
        needed_stdlib_modules,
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

/// `PartialEq` (and Debug/Clone derivability) of a struct whose fields are declared in another module of this crate: decided once over every module's
/// declarations (a per-file pass cannot see them). `registries` is (Copy, explicit Copy, non-Copy) types.
pub(super) fn crate_partial_eq_types(
    programs: &[crate::parser::Program<'_>],
    registries: (&HashSet<String>, &HashSet<String>, &HashSet<String>),
    target: CompilationTarget,
) -> crate::codegen::rust::trait_derivation::CrateDeclFacts {
    let mut g = CodeGenerator::new_for_module(SignatureRegistry::new(), target);
    g.set_copy_types_registry(registries.0.clone());
    g.set_explicit_copy_types_registry(registries.1.clone());
    g.set_non_copy_types_registry(registries.2.clone());
    let all: Vec<&crate::parser::Program<'_>> = programs.iter().collect();
    // which structs cannot derive Debug/Clone is decided over the same declarations, first (the PartialEq facts read it): a struct
    // and the struct that holds it agree whichever file is generated first
    g.collect_trait_object_types_all(&all);
    g.collect_partial_eq_types_all(&all);
    (g.partial_eq_types_snapshot(), g.crate_derive_facts_snapshot())
}

type ConstTypes = std::sync::Arc<std::collections::HashMap<String, crate::parser::Type>>;
type PackageDirs = std::collections::HashMap<String, std::path::PathBuf>;

fn packages_computed_consts(packages: &PackageDirs) -> impl Iterator<Item = String> + '_ {
    packages.iter().flat_map(|(key, dir)| crate::metadata::load_computed_consts(key, dir))
}

/// The library's constants: their types, and which of them are built at run time (see `computed_consts`).
pub(super) fn library_consts(programs: &[crate::parser::Program<'_>], packages: &PackageDirs) -> (ConstTypes, HashSet<String>) {
    let types = crate::analyzer::Analyzer::library_const_types(programs);
    let computed = crate::type_inference::computed_consts::computed_consts(programs, packages_computed_consts(packages).collect());
    (std::sync::Arc::new(types), computed)
}

pub(super) fn apply_library_consts(codegen: &mut CodeGenerator<'_>, types: &ConstTypes, computed: &HashSet<String>) {
    codegen.set_library_const_types(types);
    codegen.set_computed_consts(computed.iter().cloned(), true);
}

/// A single file's inferred number widths, and the constants of its packages that are built at run time.
pub(super) fn apply_numeric_facts(
    codegen: &mut CodeGenerator<'_>,
    inference: crate::ir::numeric_bridge::UnifiedNumericInference,
    packages: &PackageDirs,
) {
    codegen.set_numeric_inference(inference);
    codegen.set_computed_consts(packages_computed_consts(packages), false);
}
