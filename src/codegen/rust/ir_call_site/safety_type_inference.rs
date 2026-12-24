//! Infer the actual safety type of an argument expression and merge it with the solver binding.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::ir::safety_type::{BaseType, OwnedType, Region, SafetyType};
use crate::ir::signature_bridge::safety_type_from_parser_type;
use crate::parser::{Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Infer the safety type of a call-site argument from solver-resolved types,
    /// parameter borrow state, generated Rust text, and expression shape (fallback).
    pub(crate) fn infer_actual_safety_type(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
    ) -> SafetyType {
        if arg_str.ends_with(".clone()") {
            if let Expression::Identifier { name, .. } = arg_expr {
                let text_alias = self.explicit_ref_let_bindings.contains(name) && self.local_var_types.get(name).is_some_and(crate::codegen::rust::types::is_windjammer_text_type); // `let s = t` of a borrowed text `t`
                if text_alias || self.emitted_rust_ref_formals.contains(name) || self.idiom.str_slice_loop_vars.contains(name)
                    || (self.inferred_borrowed_params.contains(name)
                        && self.current_function_params.iter().any(|p| {
                            p.name == *name
                                && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                        }))
                {
                    return SafetyType::borrowed(BaseType::String, Region::fresh(12));
                }
            }
            let base = self
                .infer_expression_type(arg_expr)
                .as_ref()
                .map(crate::ir::node::parser_type_to_base_type)
                .unwrap_or(BaseType::Inferred);
            return SafetyType::owned(base);
        }

        // Generated owned String (`"lit".to_string()` / `.to_owned()`) must not be
        // classified as a borrowed string-literal — that causes a later `&` prefix
        // (`&"lit".to_string()`) for Owned formals (Objective::kill factory).
        if arg_str.ends_with(".to_string()") || arg_str.ends_with(".to_owned()") {
            return SafetyType::owned(BaseType::String);
        }
        // A module `const NAME: string` is emitted `&'static str`: borrowed text whatever its WJ type
        // says. This is the one place that decides it; every owned position (call argument, field,
        // vec! element, let, return) then gets `.to_string()` from the coercion engine.
        if self.expression_is_static_str_value(arg_expr) || self.is_text_slice_expr(arg_expr) || matches!(arg_expr, Expression::Identifier { name, .. } if self.idiom.str_slice_loop_vars.contains(name)) {
            return SafetyType::borrowed(BaseType::String, Region::fresh(13));
        }
        if crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
            arg_expr,
        ) {
            return SafetyType::owned(BaseType::String);
        }

        if matches!(arg_expr, Expression::Closure { .. })
            || matches!(
                arg_expr,
                Expression::Binary {
                    op: crate::parser::BinaryOp::Or,
                    left,
                    ..
                } if matches!(
                    &**left,
                    Expression::Identifier { name, .. } if name == "move"
                )
            )
        {
            return safety_type_from_arg_expression(arg_expr);
        }

        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) {
            return SafetyType::borrowed(BaseType::String, Region::fresh(2));
        }

        if matches!(
            arg_expr,
            Expression::Unary {
                op: crate::parser::UnaryOp::Ref | crate::parser::UnaryOp::MutRef,
                ..
            }
        ) {
            if let Some(inner_ty) = self.infer_expression_type(arg_expr) {
                return safety_type_from_parser_type(&inner_ty, None);
            }
        }

        // A module `const NAME: string` (or `let s = "lit"`) is a `&'static str`: its actual
        // type is a borrowed string whatever the WJ type says, so the one coercion table
        // converts it wherever an owned `String` is expected.
        if self.expression_is_static_str_value(arg_expr) {
            return SafetyType::borrowed(BaseType::String, Region::fresh(2));
        }

        if let Expression::Identifier { name, .. } = arg_expr {
            if let Some(param) = self
                .current_function_params
                .iter()
                .find(|p| p.name == *name)
            {
                if self.emitted_rust_ref_formals.contains(name.as_str())
                    && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                {
                    return SafetyType::borrowed(BaseType::String, Region::fresh(13));
                }
                // Any emitted `&T` formal (Custom / Vec / …) is already a Rust ref —
                // do not classify as Owned and let later oracles re-prefix `&`.
                if self.current_fn_emitted_formal_is_shared_ref(name)
                    && !self.identifier_already_mut_ref(name)
                {
                    return self.safety_type_for_param_binding(
                        arg_expr,
                        OwnedType::Ref(Region::fresh(14)),
                    );
                }
                if self.is_type_copy(&param.type_)
                    && !crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
                {
                    // Demoted Copy-aggregate formals emit `&T` in Rust. Treating them as
                    // OwnedType::Copy makes Vec/HashSet::contains Borrow → `&*entity`
                    // (auto_ref_deref_copy). Honor emitted shared-ref formals as Ref.
                    if self.emitted_rust_ref_formals.contains(name.as_str())
                        || self.inferred_borrowed_params.contains(name.as_str())
                        || self.identifier_already_ref(name)
                    {
                        return self.safety_type_for_param_binding(
                            arg_expr,
                            OwnedType::Ref(Region::fresh(0)),
                        );
                    }
                    return SafetyType::copy(crate::ir::node::parser_type_to_base_type(
                        &param.type_,
                    ));
                }
            }
            if self.borrowed_iterator_vars.contains(name) && !self.match_arm_bindings.contains(name)
            {
                // `&String` from `for p in &vec` is a shared ref, not an owned move.
                // Owned formals (`Vec::push`) then clone; `&str` formals stay a borrow.
                let base = self
                    .infer_expression_type(arg_expr)
                    .as_ref()
                    .map(|ty| match ty {
                        Type::Reference(inner) | Type::MutableReference(inner) => {
                            crate::ir::node::parser_type_to_base_type(inner)
                        }
                        other => crate::ir::node::parser_type_to_base_type(other),
                    })
                    .unwrap_or(BaseType::Inferred);
                return SafetyType::borrowed(base, Region::fresh(11));
            }
            // Match-arm bindings are owned enum/struct payloads even when
            // `local_var_types` temporarily marks them as references — except
            // genuine `Option<&T>` / `match &scrutinee` ref bindings tracked in
            // `borrowed_iterator_vars` (HashMap::get → `&String`, P3.675).
            if self.match_arm_bindings.contains(name.as_str()) {
                let ty = self.infer_expression_type(arg_expr);
                let bare = ty.as_ref().map(|ty| match ty {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                });
                let base = bare
                    .map(crate::ir::node::parser_type_to_base_type)
                    .unwrap_or(BaseType::Inferred);
                if bare.is_some_and(|t| self.is_type_copy(t)) || self.binding_name_is_copy(name) {
                    return SafetyType::copy(base);
                }
                if self.borrowed_iterator_vars.contains(name) {
                    return SafetyType::borrowed(base, Region::fresh(15));
                }
                return SafetyType::owned(base);
            }
            if self.identifier_already_mut_ref(name) {
                return self
                    .safety_type_for_param_binding(arg_expr, OwnedType::MutRef(Region::fresh(1)));
            }
            if self.identifier_already_ref(name) {
                return self
                    .safety_type_for_param_binding(arg_expr, OwnedType::Ref(Region::fresh(0)));
            }
            // Emitted owned formals: analyzer may still infer `Reference` / `&str`
            // while Rust emits `col: CatalogColumnBinding` or `text: String`.
            // Classify as Owned so last-use into `Vec::push` is Identity (move),
            // not Clone (`col.clone()`).
            if self.current_function_params.iter().any(|p| p.name == *name)
                && !self.emitted_rust_ref_formals.contains(name)
                && !self.current_fn_emitted_formal_is_shared_ref(name)
                && !self.identifier_already_mut_ref(name)
            {
                if let Some(param) = self
                    .current_function_params
                    .iter()
                    .find(|p| p.name == *name)
                {
                    let bare = match &param.type_ {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    if crate::codegen::rust::types::is_windjammer_text_type(bare)
                        || crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    {
                        return SafetyType::owned(BaseType::String);
                    }
                    if self.is_type_copy(bare) {
                        return SafetyType::copy(crate::ir::node::parser_type_to_base_type(bare));
                    }
                    return SafetyType::owned(crate::ir::node::parser_type_to_base_type(bare));
                }
            }
        }

        // Copy field reads through `&Struct` / match bindings are values in Rust
        // (`failure.status` → `i64`), not `&i64`. Treating them as Ref makes
        // ownership coercion emit `*failure.status` (E0614).
        if matches!(arg_expr, Expression::FieldAccess { .. }) {
            if let Some(ty) = self.infer_expression_type(arg_expr) {
                let bare = match &ty {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                if self.is_type_copy(bare) {
                    return SafetyType::copy(crate::ir::node::parser_type_to_base_type(bare));
                }
            }
        }

        if let Some(ownership) = ownership_from_rust_expr(arg_str) {
            let base = self
                .infer_expression_type(arg_expr)
                .as_ref()
                .map(crate::ir::node::parser_type_to_base_type)
                .unwrap_or(BaseType::Inferred);
            let mut from_ast = SafetyType {
                base,
                ownership,
                effects: crate::ir::safety_type::EffectSet::pure(),
                taint: crate::ir::safety_type::TaintStatus::Clean,
                const_eval: crate::ir::safety_type::ConstEval::Runtime,
                exec_mode: None,
            };
            from_ast = self.merge_actual_with_solver_binding(arg_expr, arg_str, from_ast);
            return from_ast;
        }

        if let Some(ty) = self.infer_expression_type(arg_expr) {
            let from_ast = safety_type_from_parser_type(&ty, None);
            return self.merge_actual_with_solver_binding(arg_expr, arg_str, from_ast);
        }

        let from_ast = safety_type_from_arg_expression(arg_expr);
        self.merge_actual_with_solver_binding(arg_expr, arg_str, from_ast)
    }


    /// Prefer current-function IR binding types, then module-wide solver lookup.
    fn merge_actual_with_solver_binding(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        from_ast: SafetyType,
    ) -> SafetyType {
        let binding = if let Expression::Identifier { name, .. } = arg_expr {
            Some(name.as_str())
        } else {
            None
        };
        if let Some(name) = binding {
            if let Some(ir_fn) = self.current_ir_function.as_ref() {
                let by_use = ir_fn.use_local_type(arg_expr);
                if let Some(from_ir) = by_use.or_else(|| ir_fn.param_types.get(name)).or_else(|| ir_fn.local_types.get(name)) {
                    let is_local = !ir_fn.param_types.contains_key(name);
                    let emitted_usize = is_local && from_ast.base == BaseType::Usize;
                    let mut merged = crate::ir::signature_bridge::merge_call_arg_actual_with_ir(
                        from_ast,
                        from_ir.clone(),
                    );
                    // `let len = raw.len()` is emitted as a Rust `usize` local whatever width the solver gave it
                    // (the `let` carries no cast), so a signed formal needs the call-site cast.
                    if emitted_usize && crate::ir::coercion::is_signed_integer_base(&merged.base) {
                        merged.base = BaseType::Usize;
                    }
                    return merged;
                }
            }
        }
        if let Some(module) = self.ir_module.as_ref() {
            if let Some(from_ir) =
                crate::ir::signature_bridge::safety_type_from_ir_binding(module, arg_str.trim())
                    .or_else(|| {
                        binding.and_then(|name| {
                            crate::ir::signature_bridge::safety_type_from_ir_binding(module, name)
                        })
                    })
            {
                return crate::ir::signature_bridge::merge_call_arg_actual_with_ir(
                    from_ast, from_ir,
                );
            }
        }
        from_ast
    }


    fn safety_type_for_param_binding(
        &self,
        arg_expr: &Expression<'ast>,
        ownership: OwnedType,
    ) -> SafetyType {
        let base = self
            .infer_expression_type(arg_expr)
            .as_ref()
            .map(type_pointee_base)
            .unwrap_or(BaseType::Inferred);
        SafetyType {
            base,
            ownership,
            effects: crate::ir::safety_type::EffectSet::pure(),
            taint: crate::ir::safety_type::TaintStatus::Clean,
            const_eval: crate::ir::safety_type::ConstEval::Runtime,
            exec_mode: None,
        }
    }


    /// True when a callee param only field-extracts the argument (partial move semantics).
    fn callee_param_field_extracts(
        &self,
        registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        _arg_name: &str,
    ) -> bool {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let sig = registry
            .get_signature(callee_name)
            .or_else(|| registry.lookup_method(callee_name))
            .or_else(|| registry.find_unique_signature_ending_with(simple))
            .or_else(|| {
                self.global_signature_registry.as_ref().and_then(|g| {
                    g.get_signature(callee_name)
                        .or_else(|| g.lookup_method(callee_name))
                        .or_else(|| g.find_unique_signature_ending_with(simple))
                })
            });
        let Some(sig) = sig else {
            return false;
        };
        let param_idx = sig.arg_param_index(arg_index);
        sig.field_extract_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            .unwrap_or(false)
    }
}

/// Detect ownership already encoded in generated Rust (e.g. prior phases emitted `&x`).
pub(super) fn ownership_from_rust_expr(expr: &str) -> Option<OwnedType> {
    let trimmed = expr.trim();
    if trimmed.starts_with("&mut ") {
        Some(OwnedType::MutRef(Region::fresh(1)))
    } else if trimmed.starts_with('&') {
        Some(OwnedType::Ref(Region::fresh(0)))
    } else if crate::ir::coercion::parens_wrap_whole(trimmed) {
        ownership_from_rust_expr(&trimmed[1..trimmed.len() - 1])
    } else if trimmed.ends_with(".to_string()") || trimmed.ends_with(".to_owned()") {
        Some(OwnedType::Owned)
    } else {
        None
    }
}

fn type_pointee_base(ty: &Type) -> BaseType {
    match ty {
        Type::Reference(inner) | Type::MutableReference(inner) => {
            crate::ir::node::parser_type_to_base_type(inner)
        }
        other => crate::ir::node::parser_type_to_base_type(other),
    }
}

fn safety_type_from_arg_expression(expr: &Expression) -> SafetyType {
    match expr {
        Expression::Literal { value, .. } => match value {
            Literal::String(_) => SafetyType::borrowed(BaseType::String, Region::fresh(2)),
            Literal::Int(_) => SafetyType::copy(BaseType::I32),
            Literal::Float(_) => SafetyType::copy(BaseType::F64),
            Literal::Bool(_) => SafetyType::copy(BaseType::Bool),
            _ => SafetyType::owned(BaseType::Inferred),
        },
        Expression::Identifier { name, .. } => {
            if name.starts_with('"') {
                SafetyType::borrowed(BaseType::String, Region::fresh(2))
            } else {
                SafetyType::owned(BaseType::Inferred)
            }
        }
        Expression::FieldAccess { .. } => {
            SafetyType::borrowed(BaseType::Inferred, Region::fresh(3))
        }
        Expression::Closure { .. } => SafetyType::owned(BaseType::Custom("FnOnce".into())),
        Expression::Binary {
            op: crate::parser::BinaryOp::Or,
            left,
            ..
        } if matches!(
            &**left,
            Expression::Identifier { name, .. } if name == "move"
        ) =>
        {
            SafetyType::owned(BaseType::Custom("FnOnce".into()))
        }
        _ => SafetyType::owned(BaseType::Inferred),
    }
}
