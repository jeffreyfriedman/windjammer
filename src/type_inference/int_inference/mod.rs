/// Integer Type Inference Engine
///
/// Tracks constraints for integer literals and unifies them across expressions.
/// Mirrors FloatInference architecture. Defaults to i32 for unknown contexts (Rust convention).
use crate::parser::ast::core::{Expression, Item, Statement};
use crate::parser::ast::operators::BinaryOp;
use crate::parser::ast::types::Type;
use crate::parser::Program;
use crate::type_inference::int_implicit_casts::{is_safe_implicit_cast, promote_types};
use crate::type_inference::struct_field_registry;
use crate::type_inference::ExprId;
use std::collections::HashMap;
use std::path::PathBuf;

/// Integer type (i32, i64, u32, u64, usize, etc.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntType {
    I32,
    I64,
    U32,
    U64,
    Usize,
    Isize,
    U8,
    I8,
    U16,
    I16,
    Unknown,
}

impl IntType {
    /// Rust suffix for codegen (e.g., 42_i32)
    pub fn rust_suffix(self) -> &'static str {
        match self {
            IntType::I32 => "i32",
            IntType::I64 => "i64",
            IntType::U32 => "u32",
            IntType::U64 => "u64",
            IntType::Usize => "usize",
            IntType::Isize => "isize",
            IntType::U8 => "u8",
            IntType::I8 => "i8",
            IntType::U16 => "u16",
            IntType::I16 => "i16",
            IntType::Unknown => "i32", // Rust default
        }
    }
}

/// Constraint on an expression's integer type
#[derive(Debug, Clone)]
pub enum IntConstraint {
    MustBe(ExprId, IntType, String),
    MustMatch(ExprId, ExprId, String),
}

/// Integer type inference state
#[derive(Clone)]
pub struct IntInference {
    pub inferred_types: HashMap<ExprId, IntType>,
    constraints: Vec<IntConstraint>,
    /// Nesting depth of block expressions whose value is used (`x += if c { a } else { b }`): the tails of
    /// those blocks are values of the enclosing expression, not the function's implicit return.
    value_block_depth: usize,
    pub errors: Vec<String>,
    function_signatures: crate::type_inference::sig_table::SigTable,
    var_assignments: HashMap<String, ExprId>,
    /// Element expr ids of `let v = vec![…]` / `[…]` so later `push`/`insert` args share that width.
    var_collection_elements: HashMap<String, Vec<ExprId>>,
    var_types: HashMap<String, Type>,
    next_seq_id: usize,
    /// Shared between per-file clones; written via make_mut.
    struct_field_types: std::sync::Arc<HashMap<String, HashMap<String, Type>>>,
    /// Library multipass: module path for the current `.wj` file (`dialogue/examples` → `["dialogue","examples"]`).
    current_file_module_path: Vec<String>,
    /// For each bare struct name, all module prefixes where that name is defined (disambiguate duplicates).
    struct_defining_module_paths: HashMap<String, Vec<Vec<String>>>,
    /// `use` resolution: bare imported type → fully qualified registry key.
    imported_type_registry_keys: HashMap<String, String>,
    /// `pub use` from each module (`module_path` as `a::b` or `""` for crate root) → exported name → qualified struct key.
    module_re_exports: HashMap<String, HashMap<String, String>>,
    /// External crate → directory (or file) containing `metadata.json` for cross-crate formals.
    external_crate_metadata_paths: HashMap<String, PathBuf>,
    /// Declared types of each dependency crate's constants (crate key -> name -> type).
    external_crate_consts: HashMap<String, HashMap<String, Type>>,
    expr_id_cache: HashMap<(usize, usize, usize), ExprId>,
    current_file_id: usize,
    file_name_to_id: HashMap<String, usize>,
    id_to_file_name: HashMap<usize, String>,
    next_file_id: usize,
    current_impl_type: Option<String>,
    const_types: crate::type_inference::const_table::ConstTable,
    /// File being collected (const lookups resolve to this file's own declarations first).
    current_file_name: String,
}

impl Default for IntInference {
    fn default() -> Self {
        Self::new()
    }
}

impl IntInference {
    pub fn new() -> Self {
        let mut inference = IntInference {
            inferred_types: HashMap::new(),
            constraints: Vec::new(),
            value_block_depth: 0,
            errors: Vec::new(),
            function_signatures: crate::type_inference::sig_table::SigTable::default(),
            var_assignments: HashMap::new(),
            var_collection_elements: HashMap::new(),
            var_types: HashMap::new(),
            next_seq_id: 1,
            struct_field_types: Default::default(),
            current_file_module_path: Vec::new(),
            struct_defining_module_paths: HashMap::new(),
            imported_type_registry_keys: HashMap::new(),
            module_re_exports: HashMap::new(),
            external_crate_metadata_paths: HashMap::new(),
            external_crate_consts: HashMap::new(),
            expr_id_cache: HashMap::new(),
            current_file_id: 0,
            file_name_to_id: HashMap::new(),
            id_to_file_name: HashMap::new(),
            next_file_id: 1,
            current_impl_type: None,
            const_types: Default::default(),
            current_file_name: String::new(),
        };

        // TDD FIX: Register stdlib method signatures (Vec, HashMap, etc.)
        inference.register_stdlib_signatures();

        inference
    }

    /// Register stdlib method signatures from the shared SignatureRegistry baseline.
    fn register_stdlib_signatures(&mut self) {
        // the stdlib's part is shared by every inference of the process and built on first use (`sig_table`)
        fn stdlib() -> &'static std::collections::BTreeMap<String, crate::type_inference::sig_table::Sig> {
            struct IntStdlibSigs(std::collections::BTreeMap<String, crate::type_inference::sig_table::Sig>);
            let reg = crate::analyzer::SignatureRegistry::stdlib();
            &reg.derived().get_or_build(|| IntStdlibSigs({
                let mut table = std::collections::BTreeMap::new();
                for (name, sig) in reg.all_signatures_for_suffix_search() {
                    let param_types = if !sig.formal_param_types.is_empty() {
                        sig.formal_param_types.clone()
                    } else {
                        sig.param_types.clone()
                    };
                    table.insert(name.clone(), (param_types, sig.return_type.clone()));
                }
                table
            })).0
        }
        self.function_signatures = crate::type_inference::sig_table::SigTable::over(stdlib);
    }

    pub fn set_current_file(&mut self, file: String) -> usize {
        self.current_file_name = file.clone();
        if let Some(&id) = self.file_name_to_id.get(&file) {
            self.current_file_id = id;
            id
        } else {
            let id = self.next_file_id;
            self.next_file_id += 1;
            self.file_name_to_id.insert(file.clone(), id);
            self.id_to_file_name.insert(id, file);
            self.current_file_id = id;
            id
        }
    }

    pub fn set_global_function_signatures(
        &mut self,
        signatures: HashMap<String, (Vec<Type>, Option<Type>)>,
    ) {
        // TDD FIX: Merge instead of replace to preserve stdlib HashMap/Vec methods
        for (key, value) in signatures {
            self.function_signatures.insert(key, value);
        }
    }

    pub fn set_global_struct_field_types(
        &mut self,
        field_types: &HashMap<String, HashMap<String, Type>>,
    ) {
        for (struct_name, fields) in field_types {
            std::sync::Arc::make_mut(&mut self.struct_field_types)
                .insert(struct_name.clone(), fields.clone());
        }
    }

    /// Multipass library: module path segments for the source file being analyzed.
    pub fn set_current_file_module_path(&mut self, path: Vec<String>) {
        self.current_file_module_path = path;
    }

    /// All defining module prefixes per bare struct name (for duplicate names across modules).
    pub fn set_struct_defining_module_paths(&mut self, paths: HashMap<String, Vec<Vec<String>>>) {
        self.struct_defining_module_paths = paths;
    }

    /// Multipass: `pub use` re-exports per module (from a full-crate pre-pass). Required for `use super::*` glob resolution.
    pub fn set_module_re_exports(&mut self, re_exports: HashMap<String, HashMap<String, String>>) {
        self.module_re_exports = re_exports;
    }

    /// Register external crate metadata roots so imported callees (e.g. `use lib::double`
    /// with `double(x: i32)`) constrain int literals via `metadata.json`.
    pub fn set_external_crate_metadata_paths(&mut self, paths: &HashMap<String, PathBuf>) {
        self.external_crate_metadata_paths = paths.clone();
    }

    pub fn add_external_crate_consts(&mut self, crate_key: &str, consts: HashMap<String, Type>) {
        self.external_crate_consts.insert(crate_key.to_string(), consts);
    }

    /// Load function signatures from external `metadata.json` when the program imports
    /// that crate (`use prebuilt_i32_lib::double`). Signature-driven — no name heuristics.
    fn load_imported_external_function_signatures<'ast>(&mut self, program: &Program<'ast>) {
        use crate::parser::ast::core::Item;

        for item in &program.items {
            let Item::Use { path, .. } = item else {
                continue;
            };
            for path in crate::type_inference::expand_use_group(path) {
            let mut module_path: Vec<String> = path
                .iter()
                .skip_while(|s| {
                    s.as_str() == "crate" || s.as_str() == "self" || s.as_str() == "super"
                })
                .cloned()
                .collect();
            if module_path.len() < 2 {
                continue;
            }
            let imported_name = module_path.pop();
            let Some(crate_name) = module_path.first() else {
                continue;
            };
            let crate_key = crate_name.replace('-', "_");
            let Some(meta_dir) = self.external_crate_metadata_paths.get(&crate_key) else {
                continue;
            };
            for (func_name, sig) in
                crate::metadata::load_function_signatures_from_metadata(meta_dir)
            {
                self.function_signatures.insert(func_name, sig);
            }
            if let (Some(consts), Some(imported)) = (self.external_crate_consts.get(&crate_key), imported_name.as_deref()) {
                self.const_types.load_imported_crate_consts(&crate_key, consts, imported);
            }
            }
        }
    }

    /// Register signatures/metadata from a program (no constraint collection).
    pub fn prepare_program<'ast>(&mut self, program: &Program<'ast>) {
        if let Some(first_item) = program.items.first() {
            if let Some(loc) = first_item.location() {
                self.set_current_file(loc.file.to_string_lossy().to_string());
            }
        }

        let file_prefix = self.current_file_module_path.clone();
        for item in &program.items {
            self.register_struct_fields_for_module(item, &file_prefix);
            self.register_function_signature(item);
            self.register_const_and_static(item);
        }

        self.load_imported_external_function_signatures(program);
        self.register_own_functions(program);
        self.register_use_imports_from_items(&program.items);
    }

    /// A function this file declares is the contract for its bare calls: a same-named function of another module or
    /// of a dependency (`is_row_key(k: u8)` beside this file's `is_row_key(prefix_len: usize, key)`) never replaces it.
    pub fn register_own_functions<'ast>(&mut self, program: &Program<'ast>) {
        for item in &program.items {
            if matches!(item, crate::parser::ast::core::Item::Function { .. }) {
                self.register_function_signature(item);
            }
        }
    }

    /// Collect integer constraints from a program (call [`Self::finish_solve`] after merging).
    pub fn collect_program_constraints<'ast>(&mut self, program: &Program<'ast>) {
        if let Some(first_item) = program.items.first() {
            if let Some(loc) = first_item.location() {
                self.set_current_file(loc.file.to_string_lossy().to_string());
            }
        }
        for item in program.items.iter() {
            self.collect_item_constraints(item);
        }
    }

    /// Merge parallel per-file inference state before a single solve pass.
    pub fn merge_parallel_state(&mut self, other: Self) {
        self.constraints.extend(other.constraints);
        self.inferred_types.extend(other.inferred_types);
        self.errors.extend(other.errors);
        // Do not merge var_assignments / var_types — function-local scratch during
        // collection; merging bare names across files causes false type conflicts.
        self.const_types.extend(other.const_types);
        self.expr_id_cache.extend(other.expr_id_cache);
        self.next_seq_id = self.next_seq_id.max(other.next_seq_id);
        self.next_file_id = self.next_file_id.max(other.next_file_id);
        for (k, v) in other.file_name_to_id {
            self.file_name_to_id.entry(k).or_insert(v);
        }
        for (k, v) in other.id_to_file_name {
            self.id_to_file_name.entry(k).or_insert(v);
        }
        self.imported_type_registry_keys
            .extend(other.imported_type_registry_keys);
    }

    /// Run constraint unification after all programs have been collected.
    pub fn finish_solve(&mut self) {
        self.solve_constraints();
    }

    /// Clear cross-file import registry before a multi-file inference pass.
    pub fn reset_imported_type_registry(&mut self) {
        self.imported_type_registry_keys.clear();
    }

    /// Main entry point: Infer integer types for a program
    pub fn infer_program<'ast>(&mut self, program: &Program<'ast>) {
        self.reset_imported_type_registry();
        self.prepare_program(program);
        self.collect_program_constraints(program);
        self.finish_solve();
    }

    /// Access raw constraints before/after solving (for unified NumericSolver integration).
    pub fn raw_constraints(&self) -> &[IntConstraint] {
        &self.constraints
    }

    /// Access the expr_id_cache for constraint conversion (ExprId → location mapping).
    pub fn expr_id_cache(&self) -> &HashMap<(usize, usize, usize), crate::type_inference::ExprId> {
        &self.expr_id_cache
    }

    /// Current file ID for location-based lookups.
    pub fn current_file_id(&self) -> usize {
        self.current_file_id
    }

    /// Export inferred variable types for IDE/MCP consumers.
    pub fn export_var_types(&self) -> std::collections::HashMap<String, String> {
        self.var_types
            .iter()
            .map(|(name, ty)| (name.clone(), format_type_for_ide(ty)))
            .collect()
    }

    /// Library-wide `const` / `static` name → type (merged across multipass files).
    /// Codegen imports these into `module_const_types` so `use crate::m::VIEWER_GRID`
    /// peers range literals correctly (P3.280).
    pub fn export_const_types(&self) -> HashMap<String, Type> {
        self.const_types.agreed()
    }

    /// Imported `const string` (metadata) lowers to `&'static str`.
    pub fn register_string_const(&mut self, name: String) {
        self.const_types.insert("", name, Type::String);
    }

    /// TDD FIX: Substitute generic type parameters with concrete types
    /// E.g., for HashMap<u32, String>::insert, parameter type K becomes u32
    /// Takes parsed Type enums, not strings
    fn substitute_generic_params_typed(&self, ty: &Type, generics: &[Type]) -> Type {
        match ty {
            Type::Custom(name) if name.len() == 1 => {
                // Single-letter types like K, V, T are likely generics
                let ch = name.chars().next().unwrap();
                if ch.is_ascii_uppercase() {
                    // Common generic parameter names and their indices
                    let idx = match ch {
                        'K' => 0, // Key type (HashMap)
                        'V' => 1, // Value type (HashMap)
                        'T' => 0, // Generic T (Vec, Option, etc.)
                        'U' => 1, // Second generic
                        'E' => 1, // Error type (Result)
                        _ => return ty.clone(),
                    };
                    if let Some(concrete) = generics.get(idx) {
                        return concrete.clone();
                    }
                }
                ty.clone()
            }
            Type::Option(inner) => Type::Option(Box::new(
                self.substitute_generic_params_typed(inner, generics),
            )),
            Type::Result(ok, err) => Type::Result(
                Box::new(self.substitute_generic_params_typed(ok, generics)),
                Box::new(self.substitute_generic_params_typed(err, generics)),
            ),
            Type::Vec(inner) => Type::Vec(Box::new(
                self.substitute_generic_params_typed(inner, generics),
            )),
            _ => ty.clone(),
        }
    }

    /// Parse a type from a string representation (e.g., "u32" → Type::Custom("u32"))
    fn parse_type_from_string(&self, s: &str) -> Type {
        // a closure parameter's written generic type (`|w: Vec<int>|`): one argument carries the width
        if let (Some(open), true) = (s.find('<'), s.ends_with('>')) {
            let inner = &s[open + 1..s.len() - 1];
            if !inner.contains(',') {
                let arg = match inner.trim() {
                    "int" => Type::Int,
                    t => self.parse_type_from_string(t),
                };
                return Type::Parameterized(s[..open].trim().to_string(), vec![arg]);
            }
        }
        match s {
            "i32" => Type::Int32,
            "i64" => Type::Int,
            "u64" => Type::Custom("u64".to_string()), // Specific u64
            "u32" => Type::Custom("u32".to_string()), // Specific u32, NOT Type::Uint!
            "usize" => Type::Custom("usize".to_string()),
            "u8" => Type::Custom("u8".to_string()),
            "i8" => Type::Custom("i8".to_string()),
            "u16" => Type::Custom("u16".to_string()),
            "i16" => Type::Custom("i16".to_string()),
            "f32" => Type::Float,
            "f64" => Type::Float,
            "bool" => Type::Bool,
            "string" => Type::String,
            _ => Type::Custom(s.to_string()),
        }
    }

    fn lookup_struct_fields(&self, type_name: &str) -> Option<&HashMap<String, Type>> {
        struct_field_registry::lookup_struct_field_map(
            &self.struct_field_types,
            type_name,
            &self.imported_type_registry_keys,
            &self.struct_defining_module_paths,
        )
    }

    /// See `float_inference::FloatInference::lookup_struct_fields_for_impl_type`.
    fn lookup_struct_fields_for_impl_type(
        &self,
        impl_type_basename: &str,
    ) -> Option<&HashMap<String, Type>> {
        let base = if let Some(idx) = impl_type_basename.find('<') {
            &impl_type_basename[..idx]
        } else {
            impl_type_basename
        };
        if !self.current_file_module_path.is_empty() {
            let k = struct_field_registry::qualify_struct_key(&self.current_file_module_path, base);
            if let Some(m) = self.struct_field_types.get(&k) {
                return Some(m);
            }
        }
        self.lookup_struct_fields(base)
    }

    fn register_struct_fields_for_module<'ast>(
        &mut self,
        item: &Item<'ast>,
        module_prefix: &[String],
    ) {
        match item {
            Item::Struct { decl, .. } => {
                let key = struct_field_registry::qualify_struct_key(module_prefix, &decl.name);
                let mut field_map = HashMap::new();
                for field in &decl.fields {
                    field_map.insert(field.name.clone(), field.field_type.clone());
                }
                std::sync::Arc::make_mut(&mut self.struct_field_types).insert(key, field_map);
            }
            Item::Mod { name, items, .. } => {
                let mut next = module_prefix.to_vec();
                next.push(name.clone());
                for sub_item in items {
                    self.register_struct_fields_for_module(sub_item, &next);
                }
            }
            _ => {}
        }
    }

    fn register_use_imports_from_items<'ast>(&mut self, items: &[Item<'ast>]) {
        for item in items {
            match item {
                Item::Use { path, alias, .. } => {
                    if path.len() == 1 && path[0].contains("::{") {
                        struct_field_registry::register_braced_use_imports(
                            &path[0],
                            &self.current_file_module_path,
                            &self.struct_field_types,
                            &self.struct_defining_module_paths,
                            &mut self.imported_type_registry_keys,
                        );
                        continue;
                    }
                    if path.last().map(|s| s.as_str()) == Some("*") {
                        if struct_field_registry::debug_struct_import_trace() {
                            crate::neprintln!(
                                "=== int_inference: glob import path={:?} file_module={:?}",
                                path, self.current_file_module_path
                            );
                        }
                        struct_field_registry::expand_glob_import(
                            path,
                            &self.current_file_module_path,
                            &self.struct_field_types,
                            &self.struct_defining_module_paths,
                            &self.module_re_exports,
                            &mut self.imported_type_registry_keys,
                        );
                        continue;
                    }
                    if path.len() < 2 {
                        continue;
                    }
                    if let Some(key) = struct_field_registry::resolve_use_path_to_qualified_key(
                        path,
                        &self.current_file_module_path,
                        &self.struct_field_types,
                        &self.struct_defining_module_paths,
                    ) {
                        let imported_name = alias
                            .clone()
                            .unwrap_or_else(|| path.last().cloned().unwrap_or_default());
                        self.imported_type_registry_keys.insert(imported_name, key);
                    }
                }
                Item::Mod { items, .. } => self.register_use_imports_from_items(items),
                _ => {}
            }
        }
    }

    fn register_function_signature<'ast>(&mut self, item: &Item<'ast>) {
        match item {
            Item::Function { decl, .. } => {
                let param_types: Vec<Type> =
                    decl.parameters.iter().map(|p| p.type_.clone()).collect();
                self.function_signatures
                    .insert(decl.name.clone(), (param_types, decl.return_type.clone()));
            }
            Item::Impl { block, .. } => {
                let type_name = block.type_name.clone();
                for func_decl in &block.functions {
                    let param_types: Vec<Type> = func_decl
                        .parameters
                        .iter()
                        .map(|p| p.type_.clone())
                        .collect();
                    let full_name = format!("{}::{}", type_name, func_decl.name);
                    self.function_signatures
                        .insert(full_name, (param_types, func_decl.return_type.clone()));
                }
            }
            Item::Enum { decl, .. } => {
                // Tuple variants are constructor functions: `Maybe::Some(10)` must type its
                // payload from the declaration (`int` → i64), not default to i32.
                for variant in &decl.variants {
                    if let crate::parser::EnumVariantData::Tuple(payload) = &variant.data {
                        self.function_signatures.insert(
                            format!("{}::{}", decl.name, variant.name),
                            (payload.clone(), Some(Type::Custom(decl.name.clone()))),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn register_const_and_static<'ast>(&mut self, item: &Item<'ast>) {
        match item {
            Item::Const { name, type_, .. } => {
                self.const_types.insert(&self.current_file_name.clone(), name.clone(), type_.clone());
            }
            Item::Static { name, type_, .. } => {
                self.const_types.insert(&self.current_file_name.clone(), name.clone(), type_.clone());
            }
            Item::Mod { items, .. } => {
                for sub_item in items {
                    self.register_const_and_static(sub_item);
                }
            }
            _ => {}
        }
    }

    fn collect_item_constraints<'ast>(&mut self, item: &Item<'ast>) {
        match item {
            Item::Function { decl, .. } => {
                self.expr_id_cache.clear();
                self.var_assignments.clear(); // TDD FIX: Clear per-function scope
                self.var_collection_elements.clear();
                let saved_var_types = self.var_types.clone(); // TDD FIX: Save for later restore
                for param in &decl.parameters {
                    self.var_types
                        .insert(param.name.clone(), param.type_.clone());
                }
                // TDD FIX: Pre-pass - populate var_types from return statements
                // e.g. "return count" with return type u32 → var_types["count"] = u32
                // Enables compound assignment "count += 1" to infer 1_u32 before we process it
                // do NOT stamp `-> i32` onto a `while i < …len()` counter — that
                // forces `let mut i: i32` + `(i as usize)` vs `.len()`. Prefer usize; cast at return.
                if let Some(return_type) = &decl.return_type {
                    for stmt in &decl.body {
                        if let Statement::Return {
                            value: Some(Expression::Identifier { name, .. }),
                            ..
                        } = stmt
                        {
                            if !Self::body_has_len_while_counter(&decl.body, name) {
                                self.var_types.insert(name.clone(), return_type.clone());
                            }
                        }
                    }
                }
                if let Some(Statement::Expression { expr, .. }) = decl.body.last() {
                    if let Some(return_type) = &decl.return_type {
                        self.constrain_expr_to_int_type(expr, return_type);
                    }
                }
                for stmt in &decl.body {
                    self.collect_statement_constraints(stmt, decl.return_type.as_ref());
                }
                // After body constraints, drop return MustBe conflicts for len-while counters
                // by not having stamped return type in the pre-pass.
                // TDD FIX: Restore saved var_types (clear function-local variables)
                self.var_types = saved_var_types;
            }
            Item::Impl { block, .. } => {
                self.current_impl_type = Some(block.type_name.clone());
                for func in &block.functions {
                    self.expr_id_cache.clear();
                    self.var_assignments.clear(); // TDD FIX: Clear per-function scope
                    self.var_collection_elements.clear();
                    let saved_var_types = self.var_types.clone(); // TDD FIX: Save for later restore
                    for param in &func.parameters {
                        self.var_types
                            .insert(param.name.clone(), param.type_.clone());
                    }
                    // TDD FIX: Pre-pass - populate var_types from return statements (same as Function)
                    // skip `-> i32` stamp on `while i < …len()` counters.
                    if let Some(return_type) = &func.return_type {
                        for stmt in &func.body {
                            if let Statement::Return {
                                value: Some(Expression::Identifier { name, .. }),
                                ..
                            } = stmt
                            {
                                if !Self::body_has_len_while_counter(&func.body, name) {
                                    self.var_types.insert(name.clone(), return_type.clone());
                                }
                            }
                        }
                    }
                    if let Some(Statement::Expression { expr, .. }) = func.body.last() {
                        if let Some(return_type) = &func.return_type {
                            self.constrain_expr_to_int_type(expr, return_type);
                        }
                    }
                    for stmt in &func.body {
                        self.collect_statement_constraints(stmt, func.return_type.as_ref());
                    }
                    // TDD FIX: Restore saved var_types (clear function-local variables)
                    self.var_types = saved_var_types.clone();
                }
                self.current_impl_type = None;
            }
            Item::Const {
                name, type_, value, ..
            } => {
                self.collect_expression_constraints(value, None);
                if let Some(int_ty) = self.extract_int_type(type_) {
                    let expr_id = self.get_expr_id(value);
                    self.constraints.push(IntConstraint::MustBe(
                        expr_id,
                        int_ty,
                        format!("const {} is {:?}", name, int_ty),
                    ));
                }
            }
            Item::Static {
                name, type_, value, ..
            } => {
                self.collect_expression_constraints(value, None);
                if let Some(int_ty) = self.extract_int_type(type_) {
                    let expr_id = self.get_expr_id(value);
                    self.constraints.push(IntConstraint::MustBe(
                        expr_id,
                        int_ty,
                        format!("static {} is {:?}", name, int_ty),
                    ));
                }
            }
            Item::Mod { name, items, .. } => {
                self.current_file_module_path.push(name.clone());
                for sub_item in items {
                    self.collect_item_constraints(sub_item);
                }
                self.current_file_module_path.pop();
            }
            _ => {}
        }
    }

    // True when `name` is the left side of `while name < … .len()`.
    fn body_has_len_while_counter(body: &[&Statement<'_>], name: &str) -> bool {
        for stmt in body {
            match stmt {
                Statement::While {
                    condition:
                        Expression::Binary {
                            left: Expression::Identifier { name: n, .. },
                            right,
                            ..
                        },
                    body: while_body,
                    ..
                } if n == name => {
                    if Self::expr_contains_len_call(right) {
                        return true;
                    }
                    if Self::body_has_len_while_counter(while_body.as_slice(), name) {
                        return true;
                    }
                }
                Statement::While {
                    body: while_body, ..
                }
                | Statement::For {
                    body: while_body, ..
                }
                | Statement::Loop {
                    body: while_body, ..
                } => {
                    if Self::body_has_len_while_counter(while_body.as_slice(), name) {
                        return true;
                    }
                }
                Statement::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    if Self::body_has_len_while_counter(then_block.as_slice(), name) {
                        return true;
                    }
                    if let Some(b) = else_block {
                        if Self::body_has_len_while_counter(b.as_slice(), name) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn expr_contains_len_call(expr: &Expression<'_>) -> bool {
        match expr {
            Expression::MethodCall { method, object, .. } => {
                crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                    method,
                    None,
                    crate::analyzer::SignatureRegistry::stdlib(),
                ) || Self::expr_contains_len_call(object)
            }
            Expression::MethodCall { object, .. } => Self::expr_contains_len_call(object),
            Expression::FieldAccess { object, .. } => Self::expr_contains_len_call(object),
            Expression::Call { function, .. } => Self::expr_contains_len_call(function),
            _ => false,
        }
    }

    /// ExprIds for value-producing tails of a statement list (if/else int unification).
    fn branch_tail_expression_ids<'ast>(&mut self, stmts: &[&'ast Statement<'ast>]) -> Vec<ExprId> {
        let Some(last) = stmts.last().copied() else {
            return Vec::new();
        };
        match last {
            Statement::Expression { expr, .. } => vec![self.get_expr_id(expr)],
            Statement::If {
                then_block,
                else_block,
                ..
            } => {
                let mut ids = self.branch_tail_expression_ids(then_block);
                if let Some(else_b) = else_block {
                    ids.extend(self.branch_tail_expression_ids(else_b));
                }
                ids
            }
            _ => Vec::new(),
        }
    }

    fn constrain_expr_to_int_type<'ast>(&mut self, expr: &Expression<'ast>, ty: &Type) {
        if let Some(int_ty) = self.extract_int_type(ty) {
            let expr_id = self.get_expr_id(expr);
            self.constraints.push(IntConstraint::MustBe(
                expr_id,
                int_ty,
                "return/constraint type".to_string(),
            ));
        }
        self.collect_expression_constraints(expr, Some(ty));
    }

    /// `for` loop: constrain the iterable and the body. NUM-PROPAGATE (D-NUM-FOR-ACC): the loop
    /// variable has the width of the elements of a local collection literal it iterates
    /// (`let v = [1, 2]; for x in v { acc += x }`).
    fn collect_for_constraints<'ast>(
        &mut self,
        pattern: &crate::parser::ast::core::Pattern<'ast>,
        iterable: &Expression<'ast>,
        body: &[&'ast Statement<'ast>],
        return_type: Option<&Type>,
    ) {
        self.collect_expression_constraints(iterable, return_type);
        let coll = match iterable {
            Expression::Identifier { name, .. } => Some(name.as_str()),
            Expression::Unary {
                op: crate::parser::UnaryOp::Ref | crate::parser::UnaryOp::MutRef,
                operand: Expression::Identifier { name, .. },
                ..
            } => Some(name.as_str()),
            _ => None,
        };
        let loop_var = match pattern {
            crate::parser::ast::core::Pattern::Identifier(n)
            | crate::parser::ast::core::Pattern::MutBinding(n) => Some(n.clone()),
            _ => None,
        };
        let elem_id = coll
            .and_then(|c| self.var_collection_elements.get(c))
            .and_then(|ids| ids.first().copied());
        let saved = match (&loop_var, elem_id) {
            (Some(n), Some(id)) => Some((n.clone(), self.var_assignments.insert(n.clone(), id))),
            _ => None,
        };
        for s in body {
            self.collect_statement_constraints(s, return_type);
        }
        if let Some((n, prev)) = saved {
            match prev {
                Some(p) => {
                    self.var_assignments.insert(n, p);
                }
                None => {
                    self.var_assignments.remove(&n);
                }
            }
        }
    }

    fn collect_statement_constraints<'ast>(
        &mut self,
        stmt: &Statement<'ast>,
        return_type: Option<&Type>,
    ) {
        match stmt {
            Statement::Let {
                pattern,
                value,
                type_,
                ..
            } => {
                let explicit_type = type_.as_ref().and_then(|ty| self.extract_int_type(ty));

                // Don't pass return_type to let statement values - they have their own types!
                self.collect_expression_constraints(value, type_.as_ref());

                let bound_name = match pattern {
                    crate::parser::ast::core::Pattern::Identifier(var_name)
                    | crate::parser::ast::core::Pattern::MutBinding(var_name) => {
                        Some(var_name.as_str())
                    }
                    _ => None,
                };
                if let Some(var_name) = bound_name {
                    let value_id = self.get_expr_id(value);
                    self.var_assignments.insert(var_name.to_string(), value_id);
                    if let Some(elems) = Self::collection_element_exprs(value) {
                        let ids: Vec<crate::type_inference::ExprId> =
                            elems.iter().map(|e| self.get_expr_id(e)).collect();
                        if !ids.is_empty() {
                            self.var_collection_elements
                                .insert(var_name.to_string(), ids);
                        }
                    }
                    if let Some(ty) = type_ {
                        self.var_types.insert(var_name.to_string(), ty.clone());
                    } else if let Some(inferred_ty) = self.infer_type_from_expression(value) {
                        // TDD: Infer var type from StructLiteral, Call, etc. for method receiver resolution
                        self.var_types.insert(var_name.to_string(), inferred_ty);
                    } else if let Some(elem_ty) = Self::collection_literal_element_type(value) {
                        // `let mut v = vec![1, 2, 3]` is `Vec<int>` so `v.push(4)` shares i64.
                        self.var_types
                            .insert(var_name.to_string(), Type::Vec(Box::new(elem_ty)));
                    } else {
                        // A new binding of the name shadows the earlier one: its type is not the earlier binding's.
                        self.var_types.remove(var_name);
                    }
                    if let Some(int_ty) = explicit_type {
                        self.constraints.push(IntConstraint::MustBe(
                            value_id,
                            int_ty,
                            format!("let {} has explicit type", var_name),
                        ));
                    }
                }

                // TDD FIX: REMOVED buggy code that constrained let values to function return type!
                // Let statements should NOT be constrained by function return type.
                // Only implicit returns (Expression statements) should be.
            }
            Statement::Expression { expr, .. } => {
                self.collect_expression_constraints(expr, return_type);
                if let Some(ret_ty) = return_type.filter(|_| self.value_block_depth == 0) {
                    if let Some(int_ty) = self.extract_int_type(ret_ty) {
                        let expr_id = self.get_expr_id(expr);
                        self.constraints.push(IntConstraint::MustBe(
                            expr_id,
                            int_ty,
                            "implicit return".to_string(),
                        ));
                    }
                }
            }
            Statement::Return {
                value: Some(expr), ..
            } => {
                self.collect_expression_constraints(expr, return_type);
                // Identifier returns must not MustBe-retype `.len()` while counters
                // (`return i` with `-> i32` keeps `i: usize` from the while peer; codegen casts).
                // Non-counter cases still get return width via the pre-pass `var_types` stamp.
                if !matches!(expr, Expression::Identifier { .. }) {
                    if let Some(ret_ty) = return_type {
                        if let Some(int_ty) = self.extract_int_type(ret_ty) {
                            let expr_id = self.get_expr_id(expr);
                            self.constraints.push(IntConstraint::MustBe(
                                expr_id,
                                int_ty,
                                "return type".to_string(),
                            ));
                        }
                    }
                }
            }
            Statement::Return { value: None, .. } => {
                // Empty return, nothing to constrain
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.collect_expression_constraints(condition, return_type);
                for s in then_block {
                    self.collect_statement_constraints(s, return_type);
                }
                if let Some(else_stmts) = else_block {
                    for s in else_stmts {
                        self.collect_statement_constraints(s, return_type);
                    }
                    let then_tails = self.branch_tail_expression_ids(then_block);
                    let else_tails = self.branch_tail_expression_ids(else_stmts);
                    for &t_id in &then_tails {
                        for &e_id in &else_tails {
                            self.constraints.push(IntConstraint::MustMatch(
                                t_id,
                                e_id,
                                "if/else branches must have same integer type".to_string(),
                            ));
                        }
                    }
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                self.collect_expression_constraints(condition, return_type);
                for s in body {
                    self.collect_statement_constraints(s, return_type);
                }
            }
            Statement::For {
                pattern,
                iterable,
                body,
                ..
            } => self.collect_for_constraints(pattern, iterable, body, return_type),
            Statement::Assignment {
                target,
                value,
                compound_op,
                ..
            } => {
                self.collect_expression_constraints(target, return_type);
                self.collect_expression_constraints(value, return_type);
                let target_id = self.get_expr_id(target);
                let value_id = self.get_expr_id(value);
                self.constraints.push(IntConstraint::MustMatch(
                    target_id,
                    value_id,
                    "assignment".to_string(),
                ));

                // Simple assignment: constrain RHS literals to the target's integer type (i64, usize, u32, …).
                // MustMatch alone can leave the literal as default i32 when the LHS is a field access.
                if compound_op.is_none() {
                    let target_type = self.infer_type_from_expression(target);
                    if let Some(ref tt) = target_type {
                        if let Some(int_ty) = self.extract_int_type(tt) {
                            if int_ty != IntType::Unknown {
                                self.constraints.push(IntConstraint::MustBe(
                                    value_id,
                                    int_ty,
                                    format!("assignment to {:?} field/variable", int_ty),
                                ));
                            }
                        }
                    }
                }

                // TDD FIX: Detect compound assignment pattern even when compound_op is None
                // Parser generates: x = x + 1 (compound_op: None, value: Binary)
                // Codegen optimizes to: x += 1
                // We need to constrain the literal to match x's type!
                //
                // Pattern: target = Binary { left: target, op: Add/Sub/Mul/Div, right: literal }
                let is_compound_pattern = if let Expression::Binary { left, op, .. } = value {
                    let targets_match = match (target, &**left) {
                        (
                            Expression::Identifier { name: t, .. },
                            Expression::Identifier { name: l, .. },
                        ) => t == l,
                        (
                            Expression::FieldAccess {
                                object: to,
                                field: tf,
                                ..
                            },
                            Expression::FieldAccess {
                                object: lo,
                                field: lf,
                                ..
                            },
                        ) => {
                            // Both are field accesses - check if same field
                            tf == lf
                                && match (&**to, &**lo) {
                                    (
                                        Expression::Identifier { name: ton, .. },
                                        Expression::Identifier { name: lon, .. },
                                    ) => ton == lon,
                                    _ => false,
                                }
                        }
                        _ => false,
                    };
                    targets_match
                        && matches!(
                            op,
                            BinaryOp::Add
                                | BinaryOp::Sub
                                | BinaryOp::Mul
                                | BinaryOp::Div
                                | BinaryOp::Mod
                        )
                } else {
                    false
                };

                // TDD FIX: Compound assignment (+=, -=, etc.) - RHS literal must match LHS type
                // e.g. count += 1 where count: u32 → 1 must be u32, not i32
                if compound_op.is_some() || is_compound_pattern {
                    let target_type = self.infer_type_from_expression(target);
                    let mut int_ty_from_target = target_type
                        .as_ref()
                        .and_then(|tt| self.extract_int_type(tt));
                    // For compound pattern (x = x + 1), constrain the RHS of the binary op
                    if is_compound_pattern {
                        if let Expression::Binary { left, right, .. } = value {
                            let left_id = self.get_expr_id(left);
                            let right_id = self.get_expr_id(right);
                            self.constraints.push(IntConstraint::MustMatch(
                                right_id,
                                left_id,
                                "compound pattern RHS must match LHS operand width".to_string(),
                            ));
                            if int_ty_from_target.is_none() {
                                int_ty_from_target = self.resolve_expression_int_type(left);
                            }
                            if let Some(int_ty) = int_ty_from_target {
                                self.constraints.push(IntConstraint::MustBe(
                                    right_id,
                                    int_ty,
                                    format!(
                                        "compound pattern RHS must match LHS type {:?}",
                                        int_ty
                                    ),
                                ));
                            }
                        }
                    } else if let Some(int_ty) = int_ty_from_target {
                        // Explicit compound_op: constrain the value directly
                        self.constraints.push(IntConstraint::MustBe(
                            value_id,
                            int_ty,
                            format!("compound assignment target has type {:?}", int_ty),
                        ));
                    }
                }
            }
            Statement::Match { value, arms, .. } => {
                self.collect_expression_constraints(value, return_type);
                for arm in arms {
                    self.collect_expression_constraints(arm.body, return_type);
                    if let Some(ret_ty) = return_type {
                        if let Some(int_ty) = self.extract_int_type(ret_ty) {
                            let expr_id = self.get_expr_id(arm.body);
                            self.constraints.push(IntConstraint::MustBe(
                                expr_id,
                                int_ty,
                                "match arm return".to_string(),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn format_type_for_ide(ty: &Type) -> String {
    crate::type_display::format_wj_type(ty)
}

include!("literal_inference.rs");
include!("get_expr_id.rs");
include!("binary_op_inference.rs");
include!("expression_constraints.rs");
include!("closure_unary_constraints.rs");
include!("constraint_solving.rs");
include!("get_int_type.rs");
