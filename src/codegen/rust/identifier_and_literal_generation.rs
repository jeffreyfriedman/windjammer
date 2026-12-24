//! Identifier and literal expression generation
//!
//! Handles generation of:
//! - Identifier expressions with auto-clone logic
//! - Literal expressions with context-sensitive float inference
//! - Try operator (?)

use crate::parser::{Expression, Literal, Type};

use super::{float_type_utilities, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    /// A static-str value (module const / literal binding) assigned into an owned text slot.
    pub(in crate::codegen::rust) fn static_str_into_owned_text_slot(
        &self,
        value: &Expression<'_>,
        target: &Expression<'_>,
    ) -> bool {
        // A struct field or element that holds a Windjammer `string` holds an owned `String` (`p.status = STATUS_POSTED`,
        // with the struct declared in another module whose field type is not in scope here).
        self.expression_is_static_str_value(value)
            && (matches!(target, Expression::FieldAccess { .. } | Expression::Index { .. })
                || self
                    .infer_expression_type(target)
                    .is_some_and(|t| crate::codegen::rust::string_utilities::type_is_owned_string(&t)))
    }

    /// `expr` is a module `const NAME: string` (or a `let s = "lit"` binding): emitted as a
    /// `&'static str`, so it is *borrowed* text even though its WJ type says `string`.
    pub(in crate::codegen::rust) fn expression_is_static_str_value(
        &self,
        expr: &Expression<'_>,
    ) -> bool {
        let name = match expr {
            Expression::Identifier { name, .. } => {
                // The binding in scope decides: `let value = 7` after an inner-block `let value = "caption"`
                // is an int, though the literal-binding set covers the whole function (#125).
                if self.local_var_types.get(name.as_str()).is_some_and(|t| {
                    matches!(t, Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool)
                }) {
                    return false;
                }
                name
            }
            // A field access is static text only when it names a module or type const (`config.NAME`);
            // a struct field never is, whatever its name (#125).
            Expression::FieldAccess { object, field, .. } => return self.field_access_names_string_const(object, field),
            _ => return false,
        };
        crate::codegen::rust::string_utilities::is_string_const_identifier(
            name,
            self.auto_clone_analysis.as_ref(),
            Some(&self.module_string_consts),
        )
    }

    /// `object.field` names a module or type `const …: string`, not a struct field: `object` is a
    /// module or type path, decided as `generate_field_access` decides between `::` and `.`.
    pub(in crate::codegen::rust) fn field_access_names_string_const(
        &self,
        object: &Expression<'_>,
        field: &str,
    ) -> bool {
        self.field_access_object_is_path(object) && self.module_string_consts.contains(field)
    }

    fn field_access_object_is_path(&self, object: &Expression<'_>) -> bool {
        match object {
            Expression::Identifier { name, .. } => {
                !self.identifier_is_local_binding(name)
                    && (name.contains("::")
                        || name.chars().next().is_some_and(|c| c.is_uppercase())
                        || self.identifier_is_static_call_root(name))
            }
            Expression::FieldAccess { object, .. } => self.field_access_object_is_path(object),
            _ => false,
        }
    }

    /// The value of `expr` can be a module string constant (`let x = KIND`, `if c { KIND } else { s }`):
    /// a `let` binding of WJ `string` type owns its text, so such a value is generated in an owned
    /// context (the constant becomes `KIND.to_string()`).
    pub(in crate::codegen::rust) fn expression_yields_static_str(&self, expr: &Expression<'_>) -> bool {
        use crate::parser::Statement;
        fn tails<'a, 'b>(stmts: &'a [&'b Statement<'b>]) -> Vec<&'a Statement<'b>> {
            stmts.last().map(|s| vec![*s]).unwrap_or_default()
        }
        fn stmt_yields(this: &CodeGenerator<'_>, st: &Statement<'_>) -> bool {
            match st {
                Statement::Expression { expr, .. } => this.expression_yields_static_str(expr),
                Statement::If { then_block, else_block, .. } => {
                    tails(then_block).iter().any(|t| stmt_yields(this, t))
                        || else_block.as_ref().is_some_and(|b| tails(b).iter().any(|t| stmt_yields(this, t)))
                }
                Statement::Match { arms, .. } => arms.iter().any(|a| this.expression_yields_static_str(a.body)),
                _ => false,
            }
        }
        match expr {
            Expression::Block { statements, .. } => tails(statements).iter().any(|t| stmt_yields(self, t)),
            other => self.expression_is_static_str_value(other),
        }
    }

    /// Copy / reborrow bindings do not need auto-clone at move+reuse sites.
    /// Shared by identifier emit and assignment so field-assign cannot re-add `.clone()`.
    pub(in crate::codegen::rust) fn ident_skips_auto_clone_as_copy(
        &self,
        name: &str,
        expr: &Expression<'ast>,
    ) -> bool {
        // Copy scalar formals (`i32`, `bool`, …) auto-copy at
        // move+reuse sites — never `x.clone()` in tuple literals or let inits.
        // Signature/type-classification driven (not method-name heuristics).
        if self.binding_is_copy_pass_by_value_scalar(name) {
            return true;
        }
        // range `for dx in -2..3` counters registered in codegen_i32_binding_names.
        if self.codegen_i32_binding_names.contains(name) {
            return true;
        }
        if self.inferred_borrowed_params.contains(name)
            || self.inferred_mut_borrowed_params.contains(name)
            || self.usize_variables.contains(name)
            || self.binding_is_runtime_non_clone(name)
        {
            return true;
        }
        if self
            .auto_clone_analysis
            .as_ref()
            .is_some_and(|a| a.string_literal_vars.contains(name))
        {
            return true;
        }
        // module `const` of a Copy type (u32 LEAF_FLAG, MAT_TRIM)
        // auto-copies — never `LEAF_FLAG.clone()` on assign or reuse.
        if self
            .module_const_type_for_binding(name)
            .is_some_and(|t| self.is_type_copy(t))
        {
            return true;
        }
        self.infer_expression_type(expr).as_ref().is_some_and(|t| {
            if self.is_type_copy(t) {
                return true;
            }
            match t {
                Type::Reference(inner) | Type::MutableReference(inner) => self.is_type_copy(inner),
                _ => false,
            }
        })
    }

    pub(in crate::codegen::rust) fn generate_identifier(
        &mut self,
        name: &str,
        expr_to_generate: &Expression<'ast>,
    ) -> String {
        // Qualified paths use :: from parser (e.g., std::fs::read)
        // Simple identifiers: variable_name -> variable_name
        // Check if this is a struct field and we're in an impl block
        // BUT: Don't apply implicit field access if:
        // 1. It's a parameter name (parameters shadow fields)
        // 2. It's a local variable (local vars shadow fields)
        let is_parameter = self.current_function_params.iter().any(|p| p.name == *name);
        let is_local_variable = self
            .local_variable_scopes
            .iter()
            .any(|scope| scope.contains(name));

        let is_implicit_self_field = self.in_impl_block
            && !is_parameter
            && !is_local_variable
            && self.current_struct_fields.contains(name);
        let base_name = if is_implicit_self_field {
            format!("self.{}", name)
        } else {
            name.to_string()
        };
        let base_name = self.qualify_external_path_identifier(&base_name);
        // Import-driven FQ for stdlib types (`use std::net::Request` → native net path),
        // so associated calls don't lower to a colliding crate-root type (`http::Request`).
        let base_name = if !is_parameter && !is_local_variable {
            self.qualify_stdlib_type_identifier(&base_name)
        } else {
            base_name
        };

        // unit keywords / `Type::Variant` paths are constructors, not bindings.
        // `Value::None` parses as one identifier (not FieldAccess) — auto_clone must
        // not emit `Value::None.clone()` (visual_scripting/graph).
        if name == "None"
            || name == "true"
            || name == "false"
            || name.ends_with("::None")
            || crate::type_classification::is_enum_variant_constructor_path(name)
        {
            return if name == "None" {
                "None".to_string()
            } else {
                name.to_string()
            };
        }

        if self.reads_through_mut_scalar_param(name) {
            return format!("*{base_name}");
        }

        // P3.574: only Copy match payloads skip the rest of this path's
        // auto-clone noise (`r.clone()` on f32). Non-Copy match bindings (e.g.
        // `HashMap`/`Map::get` → `&String`) must fall through so owned returns clone.
        if self.copy_match_payload_binding(name) {
            // Still allow `*` when the Copy payload is bound behind `Option<&Enum>`.
            if self.in_owned_value_context
                && !self.in_call_argument_generation
                && !self.generating_assignment_target
                && !self.in_field_access_object
            {
                if let Some(ty) = self.local_var_types.get(name) {
                    if let Type::Reference(inner) | Type::MutableReference(inner) = ty {
                        if self.is_type_copy(inner) {
                            return format!("*{}", base_name);
                        }
                    }
                }
            }
            return base_name;
        }

        if (self.in_match_arm_needing_string || self.in_owned_value_context)
            && self.module_string_consts.contains(name)
            && !base_name.ends_with(".to_string()")
        {
            return format!("{}.to_string()", base_name);
        }

        // AUTO-CLONE: Check if this variable needs to be cloned at this point
        // CRITICAL: Never clone assignment targets (left side of `=`)
        // DOUBLE-CLONE FIX: Skip auto-clone when inside an explicit .clone() call
        if !self.generating_assignment_target
            && !self.in_explicit_clone_call
            && !self.in_call_argument_generation
            && !self.in_field_access_object
        {
            if self.borrowed_iterator_vars.contains(name)
                && crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                    self.current_function_return_type.as_ref(),
                )
            {
                return base_name;
            }
            if let Some(ref analysis) = self.auto_clone_analysis {
                if analysis
                    .needs_clone(name, self.current_statement_idx)
                    .is_some()
                {
                    // Skip .clone() for Copy / reborrow bindings — they are implicitly
                    // copied. Assignment emit must use the same predicate.
                    if !self.ident_skips_auto_clone_as_copy(name, expr_to_generate) {
                        return format!("{}.clone()", base_name);
                    }
                }
            }

            // &self field clone: when accessing self.field in a &self method,
            // non-Copy types can't be moved out of the reference — auto-clone.
            // Skip in comparison contexts — refs compare fine without cloning.
            if is_implicit_self_field
                && self.inferred_borrowed_params.contains("self")
                && !self.suppress_borrowed_clone
            {
                let field_is_copy = self
                    .current_struct_name
                    .as_ref()
                    .and_then(|sn| self.lookup_struct_field_types(sn.as_str()))
                    .and_then(|fields| fields.get(name))
                    .is_some_and(|ty| self.is_type_copy(ty));
                if !field_is_copy {
                    return format!("{}.clone()", base_name);
                }
            }
        }

        if self.in_owned_value_context
            && !self.in_call_argument_generation
            && !self.generating_assignment_target
            && !self.in_field_access_object
        {
            if let Expression::Identifier { name, .. } = expr_to_generate {
                if let Some(ty) = self.local_var_types.get(name) {
                    if !matches!(ty, Type::Reference(_) | Type::MutableReference(_)) {
                        return base_name;
                    }
                }
            }
            if let Some(ty) = self.infer_expression_type(expr_to_generate) {
                if let Type::Reference(inner) | Type::MutableReference(inner) = &ty {
                    // `&Note` / `&String` are Copy as references. Owned context still
                    // needs `.clone()` unless the pointee itself is Copy (P3.638).
                    let pointee_copy = self.is_type_copy(inner)
                        && !crate::codegen::rust::string_utilities::type_is_owned_string(inner)
                        // `&str` is the value itself; `*s` would be unsized `str`.
                        && !matches!(inner.as_ref(), Type::Custom(n) if n == "str");
                    if pointee_copy {
                        return format!("*{}", base_name);
                    }
                    return format!("{}.clone()", base_name);
                }
            }
        }

        base_name
    }

    /// Generate code for try operator expression (expr?)
    pub(in crate::codegen::rust) fn generate_try_op(&mut self, expr: &Expression<'ast>) -> String {
        format!("{}?", self.generate_expression(expr))
    }

    pub(in crate::codegen::rust) fn generate_literal_context_sensitive(
        &self,
        lit: &Literal,
    ) -> String {
        // WINDJAMMER PHILOSOPHY: Context-sensitive float type inference
        // The compiler should infer f32 vs f64 based on the surrounding context
        // to avoid ambiguous numeric type errors (Rust E0689)
        match lit {
            Literal::Float(f) => {
                let float_type = self.context_float_literal_suffix();
                let s = f.to_string();
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    format!("{}.0_{}", s, float_type)
                } else {
                    format!("{}_{}", s, float_type)
                }
            }
            // For other literal types, delegate to canonical implementation
            _ => crate::codegen::rust::literals::generate_literal(lit),
        }
    }

    /// Float width a literal without other facts takes from its context: the struct field it initializes
    /// (most specific), else the function's return type, else `f64`.
    pub(in crate::codegen::rust) fn context_float_literal_suffix(&self) -> &'static str {
        if let (Some(struct_name), Some(field_name)) = (
            &self.current_struct_literal_name,
            &self.current_struct_field_name,
        ) {
            if let Some(fields) = self.lookup_struct_field_types(struct_name) {
                if let Some(field_type) = fields.get(field_name) {
                    float_type_utilities::extract_float_type_from_context(field_type)
                } else {
                    "f64"
                }
            } else {
                "f64"
            }
        } else if let Some(return_type) = &self.current_function_return_type {
            float_type_utilities::extract_float_type_from_context(return_type)
        } else {
            "f64"
        }
    }

    /// Generate literal without expression context (used in older code paths)
    pub(super) fn generate_literal(&self, lit: &Literal) -> String {
        // Delegate to context-sensitive version
        self.generate_literal_context_sensitive(lit)
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Module consts are re-instantiated at each use and never move: drop any "moved then
    /// reused" clone sites the usage analysis recorded for them (it cannot see their
    /// definition, so it mistakes them for parameters).
    pub(in crate::codegen::rust) fn without_module_item_clones(
        &self,
        mut analysis: crate::auto_clone::AutoCloneAnalysis,
    ) -> crate::auto_clone::AutoCloneAnalysis {
        analysis.forget_module_item_clone_sites(|name| {
            self.module_const_type_for_binding(name).is_some()
        });
        analysis
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The declared types of the library's `const` / `static` items in other files (what `use` imports): a
    /// `string` constant lowers to `&'static str` and is owned where a `String` is required, wherever it is declared.
    pub fn set_library_const_types(&mut self, consts: &std::collections::HashMap<String, Type>) {
        for (name, ty) in consts {
            if crate::codegen::rust::types::is_windjammer_text_type(ty) {
                self.module_string_consts.insert(name.clone());
            }
            self.module_const_types.entry(name.clone()).or_insert_with(|| ty.clone());
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The declared type of payload `index` of a tuple-variant constructor (`Shape::Points([..])` takes a `Vec<f32>`),
    /// so a list literal argument is generated as the payload's list.
    pub(in crate::codegen::rust) fn variant_payload_type(&self, constructor: &str, index: usize) -> Option<Type> {
        self.lookup_enum_variant_payload_types(constructor)?.get(index).cloned()
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// One argument of a payload constructor (`Some(x)`, `Shape::Points([..])`, a tuple struct): an owned value (unless
    /// written as an explicit reference), generated against the declared payload type when one is known.
    pub(in crate::codegen::rust) fn generate_payload_constructor_argument(
        &mut self,
        constructor: &str,
        index: usize,
        arg: &Expression<'ast>,
        prev_owned_context: bool,
    ) -> String {
        let prev_expected = self.call_arg_expected_type.clone();
        if let Some(payload) = self.variant_payload_type(constructor, index) {
            self.call_arg_expected_type = Some(payload);
        }
        let is_explicit_ref =
            matches!(arg, Expression::Unary { op: crate::parser::UnaryOp::Ref | crate::parser::UnaryOp::MutRef, .. });
        if !is_explicit_ref {
            self.in_owned_value_context = true;
        }
        let prev_in_call_arg = std::mem::replace(&mut self.in_call_argument_generation, true);
        let result = self.generate_value_operand(arg);
        self.in_call_argument_generation = prev_in_call_arg;
        self.in_owned_value_context = prev_owned_context;
        self.call_arg_expected_type = prev_expected;
        result
    }
}

// Receiver classification: is a bare identifier a type/module path or a value?
impl<'ast> CodeGenerator<'ast> {
    /// A constant in scope (a module `const`, or one `use` imported such as `std::f32::consts::PI`): a value, so a
    /// method on it is an instance call (`PI.to_degrees()`), never a path on a type.
    pub(in crate::codegen::rust) fn identifier_names_constant(&self, name: &str) -> bool {
        self.imported_const_names.contains(name) || self.module_const_types.contains_key(name)
    }

    pub(in crate::codegen::rust) fn identifier_is_static_call_root(&self, name: &str) -> bool {
        if self.identifier_is_local_binding(name) || self.identifier_names_constant(name) {
            return false;
        }
        if name == "std" || name == "Self" || name.contains('.') {
            return true;
        }
        if name.chars().next().is_some_and(|c| c.is_uppercase()) {
            return true;
        }
        self.is_imported_runtime_std_module(name)
            || self.imported_path_roots.contains(name)
            || self.inline_module_names.contains(name)
            || self.module_alias_map.contains_key(name)
            || self.ffi_module_aliases.contains(name)
    }

    /// Single-file inline `mod gpu { … }` callees (`gpu::load_shader`) — registry cannot
    /// prove module origin, so string literal coercion stays conservative (no `.to_string()`).
    pub(in crate::codegen::rust) fn inline_module_qualified_call(&self, func_name: &str) -> bool {
        func_name
            .split("::")
            .next()
            .is_some_and(|module| self.inline_module_names.contains(module))
    }
}
