//! Automatic clones of call arguments and field paths, and borrow expectations at the call.

use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Apply auto-clone analysis before IR coercion when a binding is reused after partial move.
    pub(crate) fn maybe_auto_clone_call_arg(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        callee_name: Option<&str>,
        arg_index: Option<usize>,
    ) -> String {
        match arg_expr {
            Expression::Identifier { name, .. } => {
                if name == "None"
                    || name == "true"
                    || name == "false"
                    || name.ends_with("::None")
                    || crate::type_classification::is_enum_variant_constructor_path(name)
                {
                    return arg_str.to_string();
                }
                // P3.574: owned non-Copy match payloads participate in auto-clone;
                // Copy match payloads still skip.
                // unit-enum formals/locals are Copy even when copy_structs lagged.
                if self.copy_match_payload_binding(name)
                    || self.expression_is_copy(arg_expr)
                    || self.binding_name_is_copy(name)
                    || self.call_arg_is_copy_identity(arg_expr, None)
                    || self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && matches!(&p.type_, Type::Custom(n) if self.enum_is_unit_copy(n))
                    })
                {
                    return arg_str.to_string();
                }
                if self.into_string_formal_params.contains(name) {
                    return arg_str.to_string();
                }
                if self.param_used_in_prior_field_extract_call(name) {
                    return arg_str.to_string();
                }
                if self.for_loop_borrow_needed.contains(name) {
                    if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
                        if let Some(sig) =
                            self.signature_registry.get_signature(callee).or_else(|| {
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(callee))
                            })
                        {
                            let _pidx = sig.arg_param_index(idx);
                            if self.local_should_move_into_owned_text_formal(name, sig, idx) {
                                return arg_str.to_string();
                            }
                        }
                        let callee_wants_borrow = self
                            .callee_arg_expects_borrow_at_call(callee, idx)
                            || self.ir_callee_arg_expects_shared_borrow(
                                &self.signature_registry,
                                callee,
                                idx,
                                None,
                                None,
                            )
                            || self.global_signature_registry.as_ref().is_some_and(|g| {
                                self.ir_callee_arg_expects_shared_borrow(g, callee, idx, None, None)
                            })
                            || self.inferred_borrowed_params.contains(name)
                            || self.emitted_rust_ref_formals.contains(name);
                        if callee_wants_borrow {
                            let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                arg_str,
                            );
                            if base.starts_with('&') {
                                return base.to_string();
                            }
                            return format!("&{base}");
                        }
                    }
                }
                if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
                    if self.should_auto_clone_reused_owned_param_at_call(name, callee, idx) {
                        return self.emit_signature_driven_reused_owned_param_clone(
                            name, arg_str, callee, idx,
                        );
                    }
                    if self.callee_param_field_extracts_by_name(callee, idx) {
                        return arg_str.to_string();
                    }
                    let analysis_wants_clone = self
                        .auto_clone_analysis
                        .as_ref()
                        .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some());
                    if analysis_wants_clone {
                        if self.caller_emits_mut_ref_formal(name)
                            && self.callee_slot_emits_mut_borrow(callee, idx)
                        {
                            return arg_str.to_string();
                        }
                        if !self.callee_arg_emits_owned_contract(callee, idx)
                            && (self.callee_arg_expects_borrow_at_call(callee, idx)
                                || self.ir_callee_arg_expects_shared_borrow(
                                    &self.signature_registry,
                                    callee,
                                    idx,
                                    None,
                                    None,
                                )
                                || self.global_signature_registry.as_ref().is_some_and(|g| {
                                    self.ir_callee_arg_expects_shared_borrow(
                                        g, callee, idx, None, None,
                                    )
                                }))
                        {
                            let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                arg_str,
                            );
                            if base.starts_with('&') {
                                return base.to_string();
                            }
                            return format!("&{base}");
                        }
                        return self.maybe_auto_clone(name, arg_str);
                    }
                    let emits_owned = self.callee_arg_emits_owned_contract(callee, idx)
                        || self
                            .signature_registry
                            .get_signature(callee)
                            .or_else(|| {
                                self.global_signature_registry
                                    .as_ref()
                                    .and_then(|g| g.get_signature(callee))
                            })
                            .is_some_and(|sig| {
                                let _pidx = sig.arg_param_index(idx);
                                self.local_should_move_into_owned_text_formal(name, sig, idx)
                            });
                    if self.borrowed_iterator_vars.contains(name) {
                        let wants_borrow = self.callee_arg_expects_borrow_at_call(callee, idx)
                            || self.ir_callee_arg_expects_shared_borrow(
                                &self.signature_registry,
                                callee,
                                idx,
                                None,
                                None,
                            )
                            || self.global_signature_registry.as_ref().is_some_and(|g| {
                                self.ir_callee_arg_expects_shared_borrow(g, callee, idx, None, None)
                            })
                            || self.ir_callee_arg_expects_mut_borrow(
                                &self.signature_registry,
                                callee,
                                idx,
                                None,
                                None,
                            );
                        if !wants_borrow && !self.binding_is_copy_pass_by_value_scalar(name) {
                            let non_copy =
                                self.infer_expression_type(arg_expr)
                                    .map(|t| {
                                        let bare = match &t {
                                            Type::Reference(inner)
                                            | Type::MutableReference(inner) => inner.as_ref(),
                                            other => other,
                                        };
                                        !self.is_type_copy(bare)
                                    })
                                    .unwrap_or(true);
                            if non_copy {
                                let base = arg_str.trim_start_matches('&');
                                if !base.ends_with(".clone()") {
                                    return format!("{base}.clone()");
                                }
                            }
                        }
                    }
                    if !emits_owned
                        && (self.ir_callee_arg_expects_mut_borrow(
                            &self.signature_registry,
                            callee,
                            idx,
                            None,
                            None,
                        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                            self.ir_callee_arg_expects_mut_borrow(g, callee, idx, None, None)
                        }) || self.ir_callee_arg_expects_shared_borrow(
                            &self.signature_registry,
                            callee,
                            idx,
                            None,
                            None,
                        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                            self.ir_callee_arg_expects_shared_borrow(g, callee, idx, None, None)
                        }))
                    {
                        let reuse_after = self.local_binding_reused_after_current_statement(name);
                        if reuse_after {
                            if let Some(sig) =
                                self.signature_registry.get_signature(callee).or_else(|| {
                                    self.global_signature_registry
                                        .as_ref()
                                        .and_then(|g| g.get_signature(callee))
                                })
                            {
                                if let Some(cloned) = crate::codegen::rust::call_site_borrow::clone_reused_binding_for_owned_vec_formal(
                                    self,
                                    sig,
                                    idx,
                                    arg_expr,
                                    arg_str,
                                    Some(callee),
                                ) {
                                    return cloned;
                                }
                            }
                            let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                arg_str,
                            );
                            if base.starts_with('&') {
                                return base.to_string();
                            }
                            return format!("&{base}");
                        }
                        return arg_str.to_string();
                    }
                }
                if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
                    if !self.callee_arg_emits_owned_contract(callee, idx)
                        && self.callee_arg_expects_borrow_at_call(callee, idx)
                    {
                        if self.local_binding_reused_after_current_statement(name) {
                            if let Some(sig) =
                                self.signature_registry.get_signature(callee).or_else(|| {
                                    self.global_signature_registry
                                        .as_ref()
                                        .and_then(|g| g.get_signature(callee))
                                })
                            {
                                if let Some(cloned) = crate::codegen::rust::call_site_borrow::clone_reused_binding_for_owned_vec_formal(
                                    self,
                                    sig,
                                    idx,
                                    arg_expr,
                                    arg_str,
                                    Some(callee),
                                ) {
                                    return cloned;
                                }
                            }
                            let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                arg_str,
                            );
                            if base.starts_with('&') {
                                return base.to_string();
                            }
                            return format!("&{base}");
                        }
                        return arg_str.to_string();
                    }
                }
                self.maybe_auto_clone(name, arg_str)
            }
            Expression::FieldAccess { .. } | Expression::Index { .. } => {
                if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
                    if self.callee_param_field_extracts_by_name(callee, idx) {
                        return arg_str.to_string();
                    }
                    let emits_owned = self.callee_arg_emits_owned_contract(callee, idx);
                    if !emits_owned && self.callee_arg_expects_borrow_at_call(callee, idx) {
                        return arg_str.to_string();
                    }
                    if self.auto_clone_field_path_wants_at_call(
                        arg_expr,
                        Some(callee),
                        Some(idx),
                        emits_owned,
                    ) {
                        return self.maybe_auto_clone_expr_path(
                            arg_expr,
                            arg_str,
                            Some(callee),
                            Some(idx),
                        );
                    }
                    if !emits_owned
                        && (self.ir_callee_arg_expects_mut_borrow(
                            &self.signature_registry,
                            callee,
                            idx,
                            None,
                            None,
                        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                            self.ir_callee_arg_expects_mut_borrow(g, callee, idx, None, None)
                        }) || self.ir_callee_arg_expects_shared_borrow(
                            &self.signature_registry,
                            callee,
                            idx,
                            None,
                            None,
                        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                            self.ir_callee_arg_expects_shared_borrow(g, callee, idx, None, None)
                        }))
                    {
                        return arg_str.to_string();
                    }
                }
                self.maybe_auto_clone_expr_path(arg_expr, arg_str, callee_name, arg_index)
            }
            _ => arg_str.to_string(),
        }
    }


    /// True when auto-clone analysis says a field/index path needs `.clone()` at this call.
    /// `needs_clone_anywhere` applies only for owned formals (never borrow callees).
    pub(super) fn auto_clone_field_path_wants_at_call(
        &self,
        arg_expr: &Expression<'ast>,
        callee_name: Option<&str>,
        arg_index: Option<usize>,
        emits_owned_formal: bool,
    ) -> bool {
        let Some(path) = Self::auto_clone_expr_path(arg_expr) else {
            return false;
        };
        if path == "None" || path.ends_with(".None") || path.ends_with("::None") {
            return false;
        }
        let Some(analysis) = self.auto_clone_analysis.as_ref() else {
            return false;
        };
        let emits_owned = emits_owned_formal
            || match (callee_name, arg_index) {
                (Some(callee), Some(idx)) => self.callee_arg_emits_owned_contract(callee, idx),
                _ => false,
            };
        if !emits_owned {
            if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
                if self.callee_arg_expects_borrow_at_call(callee, idx) {
                    return false;
                }
            }
        }
        if analysis
            .needs_clone(&path, self.current_statement_idx)
            .is_some()
        {
            return emits_owned;
        }
        emits_owned && analysis.needs_clone_anywhere(&path)
    }


    /// Shared-borrow formal at this call (demoted `&str`, `&T`, …) — not `&mut T`.
    ///
    /// Last-writers that encode `rust_shared_borrow` must use this, not
    /// [`Self::callee_arg_expects_borrow_at_call`] (that includes mut slots and
    /// would restack `&` onto an already-`&mut` binding).
    pub(in crate::codegen::rust) fn callee_arg_expects_shared_borrow_at_call(
        &self,
        callee: &str,
        arg_index: usize,
    ) -> bool {
        // Same-file demotion (`encode_line(todo: Todo)` → `todo: &Todo`) is recorded
        // on preregistered emitted formals before sibling bodies run.
        if self.preregistered_free_call_arg_expects_borrow(callee, arg_index) {
            return true;
        }
        self.ir_callee_arg_expects_shared_borrow(
            &self.signature_registry,
            callee,
            arg_index,
            None,
            None,
        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
            self.ir_callee_arg_expects_shared_borrow(g, callee, arg_index, None, None)
        })
    }


    /// Shared- or mut-borrow formal at this call (demoted `&str`, `&T`, `&mut T`, …).
    pub(in crate::codegen::rust) fn callee_arg_expects_borrow_at_call(
        &self,
        callee: &str,
        arg_index: usize,
    ) -> bool {
        self.callee_arg_expects_shared_borrow_at_call(callee, arg_index)
            || self.ir_callee_arg_expects_mut_borrow(
                &self.signature_registry,
                callee,
                arg_index,
                None,
                None,
            )
            || self.global_signature_registry.as_ref().is_some_and(|g| {
                self.ir_callee_arg_expects_mut_borrow(g, callee, arg_index, None, None)
            })
    }


    /// Clone a field/index path when auto-clone analysis recorded a move+reuse site.
    pub(crate) fn maybe_auto_clone_expr_path(
        &self,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        callee_name: Option<&str>,
        arg_index: Option<usize>,
    ) -> String {
        // unit `None` / enum `Value::None` must not pick up reuse `.clone()`.
        if arg_str == "None" || arg_str.ends_with("::None") {
            return arg_str.to_string();
        }
        if let (Some(callee), Some(idx)) = (callee_name, arg_index) {
            if self.callee_slot_emits_mut_borrow(callee, idx)
                || self.callee_arg_expects_borrow_at_call(callee, idx)
            {
                let mut kept = arg_str.to_string();
                if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr)
                {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut kept);
                }
                return kept;
            }
        }
        if arg_str.ends_with(".clone()") || arg_str.starts_with('*') {
            // Still rewrite clone → mem::take for call-arg writeback behind &mut self.
            if let Some(rewritten) = self.try_self_field_writeback_owned_arg(arg_expr, arg_str) {
                return rewritten;
            }
            return arg_str.to_string();
        }
        if let Some(rewritten) = self.try_self_field_writeback_owned_arg(arg_expr, arg_str).or_else(|| self.writeback_take_arg(arg_expr)) {
            return rewritten;
        }
        let needs =
            self.auto_clone_field_path_wants_at_call(arg_expr, callee_name, arg_index, false);
        if needs {
            // Copy values (scalars *and* aggregates like Coord/Vec3) are passed by
            // value — never `.coord.clone()` / `pc.clone()`. Non-Copy
            // enums (regression-063 Value) still clone on multi-use owned moves.
            let skip = self.infer_expression_type(arg_expr).is_some_and(|t| {
                let bare = match &t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(bare)
            }) || match arg_expr {
                Expression::Identifier { name, .. } => {
                    self.binding_is_copy_pass_by_value_scalar(name)
                }
                Expression::FieldAccess { field, .. } => self
                    .module_const_type_for_binding(field)
                    .is_some_and(|t| self.is_type_copy(t)),
                _ => false,
            };
            if !skip {
                // Clone yields an owned value. If a prior pass prefixed `&`, drop it
                // (`&stack.item.id.clone()` is `&String`, not `String`).
                let owned = if arg_str.starts_with("&mut ") {
                    arg_str
                } else {
                    arg_str.trim_start_matches('&')
                };
                return format!("{owned}.clone()");
            }
        }
        arg_str.to_string()
    }


    pub(in crate::codegen::rust) fn auto_clone_expr_path(
        expr: &Expression<'ast>,
    ) -> Option<String> {
        match expr {
            Expression::Identifier { name, .. } => Some(name.clone()),
            Expression::FieldAccess { object, field, .. } => {
                Some(format!("{}.{}", Self::auto_clone_expr_path(object)?, field))
            }
            Expression::Index { object, index, .. } => {
                let base = Self::auto_clone_expr_path(object)?;
                let index_str = match index {
                    Expression::Literal {
                        value: Literal::Int(n),
                        ..
                    } => n.to_string(),
                    Expression::Identifier { name, .. } => name.clone(),
                    _ => "*".to_string(),
                };
                Some(format!("{base}[{index_str}]"))
            }
            _ => None,
        }
    }
}
