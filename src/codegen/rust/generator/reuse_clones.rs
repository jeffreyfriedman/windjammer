//! Clones for an owned binding that is read again after the call that takes it.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when an owned caller param is passed to an owned callee formal and used again later.
    pub(in crate::codegen::rust) fn should_auto_clone_reused_owned_param_at_call(
        &self,
        param_name: &str,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        if self.callee_arg_expects_borrow_at_call(callee_name, arg_index) {
            return false;
        }
        // Reused `&mut T` formals into `&mut T` callees reborrow — never `.clone()`.
        if self.caller_emits_mut_ref_formal(param_name)
            && self.callee_slot_emits_mut_borrow(callee_name, arg_index)
        {
            return false;
        }
        if self.binding_is_copy_pass_by_value_scalar(param_name)
            || !self.caller_owned_non_copy_formal(param_name)
            || !self.callee_arg_emits_owned_contract(callee_name, arg_index)
        {
            return false;
        }
        self.param_has_later_owned_formal_pass(param_name, self.current_statement_idx)
    }

    /// Append `.clone()` for signature-driven multi-use owned params (no analyzer site required).
    pub(in crate::codegen::rust) fn append_clone_for_owned_non_copy_binding(
        &self,
        name: &str,
        arg_str: &str,
    ) -> String {
        if arg_str.ends_with(".clone()")
            || arg_str.ends_with(".to_string()")
            || arg_str.contains("std::mem::take(")
        {
            return arg_str.to_string();
        }
        if self.binding_is_copy_pass_by_value_scalar(name)
            || self.binding_name_is_copy(name)
            || self.copy_match_payload_binding(name)
            || self
                .current_function_params
                .iter()
                .find(|p| p.name == name)
                .is_some_and(|p| self.is_type_copy(&p.type_))
            || self.local_var_types.get(name).is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(bare)
            })
            || self.binding_is_runtime_non_clone(name)
        {
            return arg_str.to_string();
        }
        crate::codegen::rust::expression_utilities::append_rust_clone(arg_str)
    }

    /// Scanned runtime struct with no `Clone` (`Connection`) — never emit `.clone()`.
    pub(in crate::codegen::rust) fn type_is_runtime_non_clone(&self, ty: &Type) -> bool {
        let bare = match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        let Type::Custom(name) = bare else {
            return false;
        };
        let base = name.rsplit("::").next().unwrap_or(name.as_str());
        !self.type_is_declared_in_crate(base)
            && (self.signature_registry.runtime_type_is_non_clone(base)
                || self
                    .global_signature_registry
                    .as_ref()
                    .is_some_and(|g| g.runtime_type_is_non_clone(base)))
    }

    /// Binding whose resolved type is a scanned runtime non-`Clone` struct.
    pub(in crate::codegen::rust) fn binding_is_runtime_non_clone(&self, name: &str) -> bool {
        if self
            .current_function_params
            .iter()
            .find(|p| p.name == name)
            .is_some_and(|p| self.type_is_runtime_non_clone(&p.type_))
        {
            return true;
        }
        self.local_var_types
            .get(name)
            .is_some_and(|t| self.type_is_runtime_non_clone(t))
    }

    /// Owned caller param → owned callee formal, used again at a later owned call site.
    pub(in crate::codegen::rust) fn emit_signature_driven_reused_owned_param_clone(
        &self,
        name: &str,
        arg_str: &str,
        callee_name: &str,
        arg_index: usize,
    ) -> String {
        if self.should_auto_clone_reused_owned_param_at_call(name, callee_name, arg_index) {
            self.append_clone_for_owned_non_copy_binding(name, arg_str)
        } else {
            arg_str.to_string()
        }
    }

    /// True when an owned caller param will be passed to another owned formal later in this fn.
    pub(in crate::codegen::rust) fn caller_param_has_later_owned_formal_pass(
        &self,
        param_name: &str,
    ) -> bool {
        self.caller_owned_non_copy_formal(param_name)
            && !self.binding_is_copy_pass_by_value_scalar(param_name)
            && self.param_has_later_owned_formal_pass(param_name, self.current_statement_idx)
    }

    /// True when a local binding is read again after the current statement (liveness fact).
    pub(in crate::codegen::rust) fn local_binding_reused_after_current_statement(
        &self,
        name: &str,
    ) -> bool {
        // `map = f(map)` / tuple writeback moves then rebinds — not multi-use.
        !self.current_stmt_restores_binding_after_move(name)
            && self.read_after_current_statement(name)
    }

    /// Auto-clone / signature-driven reuse must survive post-IR borrow reapply and peel passes.
    pub(in crate::codegen::rust) fn must_preserve_auto_clone_for_reuse(
        &self,
        arg_expr: &Expression<'ast>,
    ) -> bool {
        match arg_expr {
            Expression::Identifier { name, .. } => {
                self.local_binding_reused_after_current_statement(name)
                    || self.caller_param_has_later_owned_formal_pass(name)
            }
            _ => false,
        }
    }

    /// Current statement restores `binding` after moving it into a call
    // (`let (binding, …) = f(binding, …)`). Later same-name uses are a
    /// new generation — not multi-use of this move.
    pub(in crate::codegen::rust) fn current_stmt_restores_binding_after_move(
        &self,
        binding: &str,
    ) -> bool {
        // Nested blocks swap `current_function_body` to a slice; auto-clone indices stay
        // function-wide (`auto_clone_counter`). tuple writeback must scan the full body.
        let body: Vec<&crate::parser::Statement> = if !self.full_function_body_snapshot.is_empty()
            && self.current_function_body.len() != self.full_function_body_snapshot.len()
        {
            self.full_function_body_snapshot.to_vec()
        } else {
            self.current_function_body.to_vec()
        };
        crate::auto_clone::AutoCloneAnalysis::stmt_restores_binding_after_move(
            &body,
            binding,
            self.current_statement_idx,
        )
    }

    pub(in crate::codegen::rust) fn param_has_later_owned_formal_pass(
        &self,
        param_name: &str,
        from_stmt_idx: usize,
    ) -> bool {
        // Same-stmt ownership restore (`let (row, id) = col_string(row, …)`): later
        // `row` uses the rebound value, so this move must not auto-clone.
        if from_stmt_idx == self.current_statement_idx
            && self.current_stmt_restores_binding_after_move(param_name)
        {
            return false;
        }
        self.read_after_current_statement(param_name)
    }

    pub(crate) fn maybe_auto_clone(&self, name: &str, arg_str: &str) -> String {
        // unit keywords / `Type::Variant` paths are constructors, not bindings.
        if name == "None"
            || name == "true"
            || name == "false"
            || name.ends_with("::None")
            || crate::type_classification::is_enum_variant_constructor_path(name)
        {
            return arg_str.to_string();
        }
        // Copy unit-enum formals/locals never need reuse `.clone()`.
        if self.binding_name_is_copy(name)
            || self.current_function_params.iter().any(|p| {
                p.name == name && matches!(&p.type_, Type::Custom(n) if self.enum_is_unit_copy(n))
            })
            || self
                .local_var_types
                .get(name)
                .is_some_and(|t| matches!(t, Type::Custom(n) if self.enum_is_unit_copy(n)))
        {
            return arg_str.to_string();
        }
        // P3.574 / owned non-Copy match payloads (`Ok(expr)`) still move at
        // owned formals and need analysis-driven `.clone()` on reuse. Skip only Copy
        // payloads (`r: f32`) — blanket skip caused E0382 in wj-cron.
        if self.copy_match_payload_binding(name) {
            return arg_str.to_string();
        }
        if self.in_user_written_closure && self.user_closure_params.contains(name) {
            return arg_str.to_string();
        }
        if self.current_func_is_pure_forwarding_delegate {
            return arg_str.to_string();
        }
        if self.current_fn_mixed_forwarder_params.contains(name) && self.in_if_condition {
            return arg_str.to_string();
        }
        if self.param_used_in_prior_field_extract_call(name) {
            return arg_str.to_string();
        }

        if self.current_struct_name.as_ref().is_some_and(|sn| {
            self.current_function_params
                .iter()
                .find(|p| p.name == name)
                .is_some_and(|p| self.struct_is_owned_engine_key_facade(sn, p))
        }) {
            return arg_str.to_string();
        }

        let dominated = self
            .auto_clone_analysis
            .as_ref()
            .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some());

        if !dominated || arg_str.ends_with(".clone()") || arg_str.ends_with(".to_string()") {
            return arg_str.to_string();
        }

        // Borrowed *emitted* formals (`&T`) don't move — skip clone. Owned formals that
        // the analyzer still marks Borrowed (Copy aggregates / match-project callees)
        // still move at owned call sites and need `.clone()` on reuse (regression-063 Value).
        if (self.inferred_borrowed_params.contains(name)
            || self.inferred_mut_borrowed_params.contains(name))
            && (self.emitted_rust_ref_formals.contains(name)
                || self.binding_emits_as_rust_shared_ref(name))
        {
            return arg_str.to_string();
        }

        if self.borrowed_iterator_vars.contains(name)
            && crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                self.current_function_return_type.as_ref(),
            )
        {
            return arg_str.to_string();
        }

        // Borrowed iterator elements that are Copy scalars (`&i64` from HashSet)
        // must not get `.clone()` — IR deref (`*post`) owns the value; `*post.clone()`
        // is E0614 because `&T::clone` autoderefs to owned T.
        if self.borrowed_iterator_vars.contains(name)
            && (self.binding_is_copy_pass_by_value_scalar(name) || self.binding_name_is_copy(name))
        {
            return arg_str.to_string();
        }

        if self
            .local_var_types
            .get(name)
            .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
            && crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                self.current_function_return_type.as_ref(),
            )
        {
            return arg_str.to_string();
        }

        // Only scalar Copy formals (i64/bool/…) skip clone. Copy aggregates/enums
        // (Value, Lsn, …) still need `.clone()` for multi-use owned moves (regression-063).
        // module `pub const` of Copy type (u32 MAT_TRIM / VIEWER_GRID) auto-copies —
        // never `G.clone()` / `(G as i32).clone()` / `(mats::MAT_TRIM as i32).clone()`.
        if self
            .current_function_params
            .iter()
            .find(|p| p.name == name)
            .is_some_and(|p| self.is_type_copy(&p.type_))
            || self.local_var_types.get(name).is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                self.is_type_copy(bare)
            })
            || self
                .module_const_type_for_binding(name)
                .is_some_and(|t| self.is_type_copy(t))
            || self.binding_name_is_copy(name)
        {
            return arg_str.to_string();
        }
        if self.binding_is_copy_pass_by_value_scalar(name) {
            return arg_str.to_string();
        }
        // `(x as i32)` / `(max_size as i32)` already yields a Copy scalar —
        // array-for bindings and untyped `max()` locals must not grow `.clone()`.
        if Self::arg_str_is_copy_scalar_numeric_cast(arg_str) {
            return arg_str.to_string();
        }
        if self.binding_is_runtime_non_clone(name) {
            return arg_str.to_string();
        }

        crate::codegen::rust::expression_utilities::append_rust_clone(arg_str)
    }
}
