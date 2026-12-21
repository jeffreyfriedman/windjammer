//! Formal-ownership passes run during setup: promote readonly params to borrows, keep owned formals for key and try-op forwards.

use crate::analyzer::*;
use crate::codegen::rust::type_analysis;
use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Only preserve owned text formals when explicitly marked; map-key-only Borrowed
    /// params keep `&str` so call sites avoid double-ref.
    pub(super) fn preserve_owned_formals_for_collection_key_only_params(&mut self, func: &FunctionDecl<'ast>) {
        for param in &func.parameters {
            if param.name == "self" {
                continue;
            }
            if !crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                continue;
            }
            // Explicit keep-owned marks only — do not demote Borrowed map keys to Owned.
            if self.collection_key_owned_params.contains(&param.name) {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.str_ref_optimized_params.remove(&param.name);
            }
            let _ = func;
        }
    }


    /// Promote readonly/unused `Vec` params to borrowed formals (`.len()` / `[i]` reads only).
    pub(super) fn promote_unused_readonly_vec_params_to_borrowed(&mut self, func: &FunctionDecl<'ast>) {
        let unused = self.compute_unused_formal_parameter_names(func);
        for param in &func.parameters {
            if param.name == "self" || !Self::param_type_is_vec_container(&param.type_) {
                continue;
            }
            if self.inferred_borrowed_params.contains(&param.name)
                || self.inferred_mut_borrowed_params.contains(&param.name)
            {
                continue;
            }
            if self.param_consumed_as_for_loop_iterable(func.body.as_slice(), &param.name) {
                continue;
            }
            // bare forward into owned FFI / owned siblings (`return_f64_ffi(buf)`)
            // must keep Owned — `expression_uses_param_as_read_operand` treats call args as
            // "readonly" and would otherwise demote to `&Vec` then bare-pass into `Vec` FFI.
            if self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
                || self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func)
            {
                continue;
            }
            if unused.contains(&param.name)
                || self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                // Store-only `Vec<u8>` constructors (`from_bytes`) emit `&Vec` and clone at
                // the struct field — callers can borrow (regression-049). Other Vec element types
                // (e.g. `Vec<String>` field assignment) keep Owned formals.
                || (Self::param_type_is_byte_vec(&param.type_)
                    && (self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                        || self.param_moves_via_struct_literal_init(
                            func.body.as_slice(),
                            &param.name,
                        )))
            {
                self.inferred_borrowed_params.insert(param.name.clone());
            }
        }
    }


    // Params that only forward explicit `.clone()` to demoted borrow callees stay owned.
    pub(super) fn strip_borrow_inference_for_explicit_clone_demoted_callees(
        &mut self,
        func: &FunctionDecl<'ast>,
    ) {
        for param in &func.parameters {
            if param.name == "self" {
                continue;
            }
            if self.param_used_via_explicit_user_clone(func.body.as_slice(), &param.name)
                || self.param_rebound_as_mutable_local(func.body.as_slice(), &param.name)
                || self.param_explicit_clone_forwards_to_demoted_borrow_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
            {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
        }
    }


    /// Promote params forwarded to `&mut T` callees (e.g. `cache.clear(grid, …)`).
    pub(super) fn promote_callee_forwarded_mut_borrows(&mut self, func: &FunctionDecl<'ast>) {
        for param in &func.parameters {
            if param.name == "self" || self.is_type_copy(&param.type_) {
                continue;
            }
            if self.inferred_mut_borrowed_params.contains(&param.name) {
                continue;
            }
            if self.param_rebound_as_mutable_local(func.body.as_slice(), &param.name) {
                continue;
            }
            if self.param_passed_to_mut_borrowing_callee(func.body.as_slice(), &param.name, func) {
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                self.inferred_borrowed_params.remove(&param.name);
            }
        }
    }


    /// Params forwarded to both borrowing and owning callees keep owned formals (dogfood `Key`).
    pub(super) fn strip_borrow_inference_for_owning_param_uses(&mut self, func: &FunctionDecl<'ast>) {
        for param in &func.parameters {
            if param.name == "self" || self.is_type_copy(&param.type_) {
                continue;
            }
            // Loop body reuse beats single owning callee signature (dialog game_state).
            if Self::param_is_used_inside_loop_body(func.body.as_slice(), &param.name) {
                continue;
            }
            if self.param_is_non_self_forward_facade_borrow_candidate(param, func) {
                continue;
            }
            if self.param_passed_to_owned_self_method_arg(func.body.as_slice(), &param.name, func)
                || self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || (self.param_only_forwards_to_emitted_owned_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) && !self.param_only_forwards_to_registry_borrow_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ))
                || crate::compiler::multipass_bare_pass_demotion::param_forwards_fields_in_call_args_only(
                    func.body.as_slice(),
                    &param.name,
                )
                || self.param_only_used_as_owned_custom_method_receiver(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                || self.param_consumed_as_for_loop_iterable(func.body.as_slice(), &param.name)
                || (self
                    .current_struct_name
                    .as_ref()
                    .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, param))
                    // Asymmetric Value: field-projection-only params keep `&T` even on
                    // Key-facade structs (`apply_patch_put(key, &value)`).
                    && !self.param_only_used_via_field_or_index_projection(
                        func.body.as_slice(),
                        &param.name,
                    ))
            {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
        }
    }


    /// Promote non-Copy params used only as read operands (e.g. `value.data.len()`) to borrowed
    /// formals so preregister converges `&Value` before sibling callers emit (`put_value` →
    /// `apply_patch_put(key, &value)`).
    pub(super) fn promote_readonly_operand_borrows(
        &mut self,
        func: &FunctionDecl<'ast>,
        analyzed: &AnalyzedFunction<'_>,
    ) {
        for param in &func.parameters {
            if param.name == "self" {
                continue;
            }
            // Copy scalars never demote; Copy aggregates may still borrow when used only
            // via field projection (`run_query(graph: Graph)` reading `graph.count`).
            if self.is_type_copy(&param.type_) {
                if crate::type_classification::is_copy_pass_by_value_formal(&param.type_) {
                    continue;
                }
                let field_proj_only = self.param_only_used_via_field_or_index_projection(
                    func.body.as_slice(),
                    &param.name,
                ) && !self.param_has_owning_method_use(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) && !self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) && !self
                    .param_has_field_or_index_move_binding(&param.name);
                if !field_proj_only {
                    continue;
                }
            }
            if self.param_multiparam_store_keeps_owned_key_formal(param, func) {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
                continue;
            }
            if matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_)) {
                continue;
            }
            // Field moves (`let bytes = key.bytes`) need owned formals — do not promote.
            if self.param_has_field_or_index_move_binding(&param.name) {
                self.inferred_borrowed_params.remove(&param.name);
                continue;
            }
            if self.inferred_borrowed_params.contains(&param.name)
                || self.inferred_mut_borrowed_params.contains(&param.name)
            {
                continue;
            }
            if self.param_passed_via_tryop_to_borrowing_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) {
                continue;
            }
            // Mutated params (field writes or `&mut self` methods) must not become shared `&T`.
            // Owned vs MutBorrowed is decided by analyzer/IR — only block the demotion here.
            if analyzed.mutated_parameters.contains(&param.name) {
                self.inferred_borrowed_params.remove(&param.name);
                continue;
            }
            // Returned/moved params must stay Owned (solver lattice + API intent).
            // Exception: associated WJ `string` identity returns may demote to `&str`
            // (`Self::extract_extension`) — free-function identity stays owned.
            if analyzed.returned_parameters.contains(&param.name)
                && !self.associated_text_identity_return_may_borrow(func, param, analyzed) {
                    self.inferred_borrowed_params.remove(&param.name);
                    continue;
                }
            if self.param_stored_in_owned_payload(func.body.as_slice(), &param.name) {
                self.inferred_borrowed_params.remove(&param.name);
                continue;
            }
            // Trust analyzer/IR Owned — do not demote to shared `&T` in codegen.
            // Exceptions:
            // - `Vec` params used only for readonly `.len()` / `[i]` (indexing over-owns)
            // - Custom/enum params used only via field projection (`value.data.len()`) so
            // asymmetric facades converge `&Value` before callers emit (apply_patch_put).
            // - WJ `string` params only discarded (`let _ = path`) → `&str`.
            if matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(crate::analyzer::OwnershipMode::Owned)
            ) {
                // P3.609: discard-only Vec stubs stay Owned (`let _ = data` ≠ `.len()` scan).
                let vec_readonly = Self::param_type_is_vec_container(&param.type_)
                    && !self.param_is_vec_discard_only_stub(func, param)
                    && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                    && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func);
                let field_proj_readonly = self.param_only_used_via_field_or_index_projection(
                    func.body.as_slice(),
                    &param.name,
                ) && !self.param_only_used_as_owned_custom_method_receiver(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                    && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
                    && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                    && !self.param_multiparam_store_keeps_owned_key_formal(param, func)
                    // P3.582: returning/moving `param.field` is not readonly projection.
                    && !self.param_has_field_or_index_move_binding(&param.name,
                    )
                    && !(analyzed.mutated_parameters.contains(&param.name)
                        && !analyzed.returned_parameters.contains(&param.name))
                    && !matches!(
                        analyzed.inferred_ownership.get(&param.name),
                        Some(crate::analyzer::OwnershipMode::MutBorrowed)
                    );
                let text_discard_only = crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                        && self.param_only_used_in_simple_or_tuple_discard(
                            func.body.as_slice(),
                            &param.name,
                        )
                        // Trait impl formals must stay owned String (match trait + callers).
                        // Discard-only demotion would keep `tenant_id: String` in emit but
                        // mark Borrowed → env `+ ""` emits `create(&_temp0)` (P3.308).
                        && !self.in_trait_impl;
                // Returned associated WJ `string` → `&str` + `.to_string()` at return/tail.
                let text_return_coerce =
                    self.associated_text_identity_return_may_borrow(func, param, analyzed);
                if !vec_readonly
                    && !field_proj_readonly
                    && !text_discard_only
                    && !text_return_coerce
                {
                    continue;
                }
                if field_proj_readonly || vec_readonly {
                    self.inferred_borrowed_params.insert(param.name.clone());
                    continue;
                }
                if text_discard_only || text_return_coerce {
                    self.inferred_borrowed_params.insert(param.name.clone());
                    self.str_ref_optimized_params.insert(param.name.clone());
                    continue;
                }
            }
            if (self.current_fn_mixed_forwarder_params.contains(&param.name)
                || self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                || self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || self
                    .current_struct_name
                    .as_ref()
                    .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, param)))
                && !self.param_is_non_self_forward_facade_borrow_candidate(param, func)
            {
                // Asymmetric facades: field-projection-only params (e.g. `value.data.len()`)
                // still demote to `&T` even when the sibling Key param is a keep-owned facade.
                if !self.param_only_used_via_field_or_index_projection(
                    func.body.as_slice(),
                    &param.name,
                ) {
                    continue;
                }
            }
            if self.param_is_non_self_forward_facade_borrow_candidate(param, func) {
                self.inferred_borrowed_params.insert(param.name.clone());
                continue;
            }
            if self.param_has_owning_method_use(func.body.as_slice(), &param.name, func) {
                continue;
            }
            if self.param_consumed_as_for_loop_iterable(func.body.as_slice(), &param.name) {
                continue;
            }
            if self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            ) && !(Self::param_type_is_vec_container(&param.type_)
                && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func))
            {
                continue;
            }
            if self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                && !self.param_has_field_or_index_move_binding(&param.name)
                && !self.param_multiparam_store_keeps_owned_key_formal(param, func)
                && !self.param_only_used_as_owned_custom_method_receiver(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
            {
                self.inferred_borrowed_params.insert(param.name.clone());
            }
        }
    }


    pub(super) fn param_is_non_self_forward_facade_borrow_candidate(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // Registry-aware Copy aggregates (Vec3, …) must stay owned formals.
        if self.is_type_copy(&param.type_) {
            return false;
        }
        self.count_non_self_params(func) >= 2
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && self.param_passed_to_non_self_receiver_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            )
    }

    /// TryOp forwards (`process(data)?`) keep owned outer formals — borrow only at the call site.
    pub(super) fn preserve_owned_formals_for_tryop_forwards(&mut self, func: &FunctionDecl<'ast>) {
        for param in &func.parameters {
            if param.name != "self"
                && self.param_passed_via_tryop_to_borrowing_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
            {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.emitted_rust_ref_formals.remove(&param.name);
            }
        }
    }


    /// Promote owned params to borrowed when the body only forwards them to borrowing callees.
    pub(super) fn promote_callee_forwarded_borrows(&mut self, func: &FunctionDecl<'ast>) {
        for param in &func.parameters {
            if param.name == "self" {
                continue;
            }
            if type_analysis::is_copy_type(&param.type_) {
                continue;
            }
            if self.inferred_borrowed_params.contains(&param.name)
                || self.inferred_mut_borrowed_params.contains(&param.name)
            {
                continue;
            }
            // Runtime AsRef<&str> forwards keep owned WJ `string` formals only when
            // callee signatures do not already expect a borrow (fs AsRef<Path> demotes).
            if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                && self.param_asref_runtime_forces_owned_formal(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
            {
                self.inferred_borrowed_params.remove(&param.name);
                self.str_ref_optimized_params.remove(&param.name);
                continue;
            }
            if self
                .current_struct_name
                .as_ref()
                .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, param))
            {
                self.inferred_borrowed_params.remove(&param.name);
                continue;
            }
            if self.param_single_arg_owned_self_or_field_forward(param, func) {
                self.inferred_borrowed_params.remove(&param.name);
                continue;
            }
            if self.param_should_emit_borrowed_delegation_formal(param, func) {
                self.inferred_borrowed_params.insert(param.name.clone());
                if crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                    self.str_ref_optimized_params.insert(param.name.clone());
                }
            } else if self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func)
                && !self.param_passed_via_tryop_to_borrowing_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !self.param_single_arg_owned_self_or_field_forward(param, func)
                && !self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !self.param_only_forwarded_to_qualified_collection_key_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
            {
                self.inferred_borrowed_params.insert(param.name.clone());
                if crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                    self.str_ref_optimized_params.insert(param.name.clone());
                }
            } else if self.param_only_forwards_to_registry_borrow_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) {
                self.inferred_borrowed_params.insert(param.name.clone());
                if crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
                    self.str_ref_optimized_params.insert(param.name.clone());
                }
            }
        }
    }
}
