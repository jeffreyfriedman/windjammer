//! Setters the driver calls before generation: type registries, inference results, IR, output and source files.

use super::CodeGenerator;
use super::IrCutoverConfig;
use crate::analyzer::*;

impl<'ast> CodeGenerator<'ast> {
    /// Pre-populate struct field types from cross-module definitions.
    /// This enables type inference for fields on imported structs,
    /// preventing unnecessary .clone() on Copy-type fields.
    pub fn set_global_struct_field_types(
        &mut self,
        field_types: std::collections::HashMap<
            String,
            std::collections::HashMap<String, crate::parser::Type>,
        >,
    ) {
        // Track simple names → all qualified sources for disambiguation. When two structs share a simple name (e.g., rpg::item::ItemStack vs
        // inventory::item_stack::ItemStack), we only store field types under the simple name when ALL sources agree on a given field's type.
        let mut simple_name_fields: std::collections::HashMap<
            String,
            std::collections::HashMap<String, Vec<crate::parser::Type>>,
        > = std::collections::HashMap::new();

        for (struct_name, fields) in &field_types {
            // Always insert under qualified name
            self.struct_field_types
                .entry(struct_name.clone())
                .or_default()
                .extend(fields.clone());

            if let Some(base) = struct_name.rsplit("::").next() {
                if base != struct_name.as_str() {
                    let entry = simple_name_fields.entry(base.to_string()).or_default();
                    for (field_name, field_type) in fields {
                        entry
                            .entry(field_name.clone())
                            .or_default()
                            .push(field_type.clone());
                    }
                }
            }
        }

        // For simple name entries, only store fields where ALL sources agree on the type.
        // This prevents e.g. ItemStack.quantity being incorrectly resolved as u32 when one definition has i32 and another has u32.
        for (base_name, field_sources) in simple_name_fields {
            let mut safe_fields = std::collections::HashMap::new();
            for (field_name, types) in field_sources {
                if types.len() == 1 || types.windows(2).all(|w| w[0] == w[1]) {
                    safe_fields.insert(field_name, types.into_iter().next().unwrap());
                }
                // If types disagree for this field, skip it (ambiguous)
            }
            if !safe_fields.is_empty() {
                self.struct_field_types
                    .entry(base_name)
                    .or_default()
                    .extend(safe_fields);
            }
        }
    }

    /// Set Copy types registry from the global compiler state.
    /// This enables is_copy_type to recognize user-defined types with @derive(Copy)
    /// (e.g., VoxelType, FaceDirection) in addition to primitive Copy types.
    pub fn set_serde_available(&mut self, available: bool) {
        self.serde_available = available;
    }

    pub fn set_copy_types_registry(&mut self, registry: std::collections::HashSet<String>) {
        self.copy_types_registry = registry;
    }

    pub fn set_explicit_copy_types_registry(
        &mut self,
        registry: std::collections::HashSet<String>,
    ) {
        self.explicit_copy_types_registry = registry;
    }

    pub fn set_non_copy_types_registry(&mut self, registry: std::collections::HashSet<String>) {
        self.non_copy_types_registry = registry;
    }

    /// Pre-populate enum variant payload types from the whole library (cross-module factory helpers).
    pub fn set_global_enum_variant_types(
        &mut self,
        variant_types: std::collections::HashMap<String, Vec<crate::parser::Type>>,
    ) {
        self.enum_variant_types.extend(variant_types);
    }

    /// Register stdlib type → Rust path mappings for FQ enum/struct references.
    pub fn set_stdlib_type_rust_paths(&mut self, paths: std::collections::HashMap<String, String>) {
        self.stdlib_type_rust_paths.extend(paths);
    }

    /// Set analyzed trait methods (used for trait signature inference from impls)
    pub fn set_analyzed_trait_methods(
        &mut self,
        methods: std::collections::HashMap<
            String,
            std::collections::HashMap<String, crate::analyzer::AnalyzedFunction<'ast>>,
        >,
    ) {
        self.analyzed_trait_methods = methods;
    }

    /// Set inferred trait bounds for functions
    pub fn set_inferred_bounds(
        &mut self,
        bounds: std::collections::HashMap<String, crate::inference::InferredBounds>,
    ) {
        self.inferred_bounds = bounds;
    }

    /// Set unified numeric inference for expression-level float/int type resolution.
    pub fn set_numeric_inference(
        &mut self,
        inference: crate::ir::numeric_bridge::UnifiedNumericInference,
    ) {
        self.merge_numeric_inference_const_types(&inference);
        self.numeric_inference = Some(std::sync::Arc::new(inference));
    }

    /// Share one global unified numeric inference across library codegen passes.
    pub fn set_shared_numeric_inference(
        &mut self,
        inference: std::sync::Arc<crate::ir::numeric_bridge::UnifiedNumericInference>,
    ) {
        self.merge_numeric_inference_const_types(inference.as_ref());
        self.numeric_inference = Some(inference);
    }

    /// P3.280: fold library-wide int-collector const types into `module_const_types`
    /// so imported consts (`use crate::m::VIEWER_GRID`) peer-drive i32 range literals.
    fn merge_numeric_inference_const_types(
        &mut self,
        inference: &crate::ir::numeric_bridge::UnifiedNumericInference,
    ) {
        for (name, ty) in inference.export_const_types() {
            if crate::codegen::rust::types::is_windjammer_text_type(&ty) {
                // `const string` lowers to `&'static str`. Call sites in other
                // modules must own it into `String` formals (P3.740).
                self.module_string_consts.insert(name.clone());
            }
            self.module_const_types.entry(name).or_insert(ty);
        }
    }

    /// Backwards-compatible: wrap a FloatInference into UnifiedNumericInference.
    pub fn set_float_inference(&mut self, float_inf: crate::type_inference::FloatInference) {
        let unified =
            crate::ir::numeric_bridge::UnifiedNumericInference::from_float_only(float_inf);
        self.numeric_inference = Some(std::sync::Arc::new(unified));
    }

    /// Backwards-compatible: wrap an IntInference into UnifiedNumericInference.
    pub fn set_int_inference(&mut self, int_inf: crate::type_inference::IntInference) {
        let unified = crate::ir::numeric_bridge::UnifiedNumericInference::from_int_only(int_inf);
        self.merge_numeric_inference_const_types(&unified);
        self.numeric_inference = Some(std::sync::Arc::new(unified));
    }

    /// Set IR cutover configuration explicitly (for testing).
    pub fn set_ir_cutover_config(&mut self, config: IrCutoverConfig) {
        self.config.ir_cutover = config.clone();
        self.ir_cutover = config;
    }

    /// Inject the explicit compiler configuration (built once at the driver edge).
    pub fn set_config(&mut self, config: crate::compiler_config::CompilerConfig) {
        self.ir_cutover = config.ir_cutover.clone();
        self.config = config;
    }

    pub fn config(&self) -> &crate::compiler_config::CompilerConfig {
        &self.config
    }

    /// Store an IR module for cutover. The codegen will look up the right IrFunction
    /// by name when processing each AnalyzedFunction, and retain the full module for
    /// solver binding lookup at call sites.
    pub fn set_ir_module(&mut self, module: crate::ir::pipeline::IrModule) {
        self.ir_module_functions = module.functions.clone();
        self.ir_module = Some(module);
    }

    /// Attach solver-resolved IR functions for this file (multipass library builds).
    pub fn set_ir_functions(&mut self, functions: Vec<crate::ir::node::IrFunction>) {
        self.ir_module_functions = functions.clone();
        if let Some(ref mut module) = self.ir_module {
            module.functions = functions;
        }
    }

    /// Attach the converged crate-wide registry for lookup fallback (library multipass codegen).
    pub fn set_global_signature_registry(&mut self, registry: std::sync::Arc<SignatureRegistry>) {
        self.extern_function_names
            .extend(registry.collect_all_extern_names());
        self.global_signature_registry = Some(registry);
    }

    /// Used with multipass library builds to resolve `use super::...::Type` across sibling `.wj` modules.
    pub fn set_library_source_root(&mut self, root: std::path::PathBuf) {
        self.library_source_root = Some(root);
    }

    pub fn set_type_defining_modules(
        &mut self,
        map: std::collections::HashMap<String, Vec<Vec<String>>>,
    ) {
        self.type_defining_modules = map;
    }

    /// Multipass: parent-module `use` + `parent::symbol` call sites when `symbol` is defined in
    /// `parent/child/*.wj` (e.g. `ffi/api.wj`).
    pub fn set_extern_submodule_qualifiers(
        &mut self,
        map: std::collections::HashMap<(String, String), String>,
    ) {
        self.extern_submodule_qualifiers = map;
    }

    // ============================================================================
    // SOURCE MAP TRACKING
    // ============================================================================

    /// Set the output file path for source mapping
    pub fn set_output_file(&mut self, path: impl Into<std::path::PathBuf>) {
        self.current_output_file = path.into();
    }

    /// The Rust file being generated, the generated tree's root (output directory) and the source tree it mirrors:
    /// module positions are read from these, never from directory names.
    pub fn set_output_position(
        &mut self,
        output_file: impl Into<std::path::PathBuf>,
        output_root: impl Into<std::path::PathBuf>,
        source_root: impl Into<std::path::PathBuf>,
    ) {
        self.current_output_file = output_file.into();
        self.output_root = Some(output_root.into());
        self.module_source_root = Some(source_root.into());
    }

    /// Set whether this generator is producing module code (vs entry point)
    pub fn set_is_module(&mut self, is_module: bool) {
        self.is_module = is_module;
    }

    /// Set the Windjammer source file path for source mapping
    pub fn set_source_file(&mut self, path: impl Into<std::path::PathBuf>) {
        self.current_wj_file = path.into();
    }

    /// Where each bare import of the file being generated starts (`crate::resolve::import_starts`, by the path as
    /// written): the import writer takes these over the files it can see around the output.
    pub fn set_import_starts(
        &mut self,
        starts: std::collections::HashMap<String, crate::resolve::ImportStart>,
    ) {
        self.import_starts = starts;
    }
}
