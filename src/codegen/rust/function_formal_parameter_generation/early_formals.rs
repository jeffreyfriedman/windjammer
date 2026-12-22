//! Rules that decide a formal before the body facts are gathered: source contracts, forwarders,
//! registry demotions, readonly aggregates and lookup keys.

use super::{FormalSite, PayloadFacts, Step};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::formal_slot::sig_formal_slot;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;
use std::ops::ControlFlow::{Break, Continue};

impl<'ast> CodeGenerator<'ast> {
    /// Formals that keep the source type: the body rebinds or explicitly clones the parameter, passes it
    /// through `?`, implements a trait item, or the IR solver decided it is owned.
    pub(super) fn formal_kept_owned_by_source(&mut self, site: FormalSite<'_, 'ast>) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            unused_params,
            ..
        } = site;
        if param.name != "self"
            && (self.param_rebound_as_mutable_local(func.body.as_slice(), &param.name)
                || self.param_used_via_explicit_user_clone(func.body.as_slice(), &param.name))
        {
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            let type_str = self.type_to_rust(&param.type_);
            let mut_prefix = if self.param_explicit_clone_targets_mut_borrow_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) {
                "mut "
            } else {
                ""
            };
            return Break(format!("{mut_prefix}{}: {type_str}", param.name));
        }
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
            return Break(format!(
                "{}: {}",
                param.name,
                self.type_to_rust(&param.type_)
            ));
        }
        // E0053: trait impl non-self formals must match trait AST types (owned
        // `Vec<T>`, `string`, etc.) — do not demote thin forwarders to `&T`.
        if self.in_trait_impl
            && param.name != "self"
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
        {
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
            if self.trait_formal_mode(&func.name, param_idx) == Some(OwnershipMode::MutBorrowed)
                && !param.is_mutable
            {
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                self.emitted_rust_ref_formals.insert(param.name.clone());
                return Break(format!(
                    "{}: &mut {}",
                    param.name,
                    self.type_to_rust(&param.type_)
                ));
            }
            return Break(self.format_trait_impl_owned_formal(param, analyzed));
        }
        if let Some(formal) = self.formal_from_ir_owned(param, param_idx, func, unused_params) {
            return Break(formal);
        }
        if param.name != "self"
            && self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
            && self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_type_copy(&param.type_)
        {
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
            return Break(format!(
                "{}: {}",
                param.name,
                self.type_to_rust(&param.type_)
            ));
        }
        Continue(())
    }

    /// A same-file wrapper that only forwards the parameter takes the borrow its callee takes.
    pub(super) fn pure_forwarder_borrowed_formal(&mut self, site: FormalSite<'_, 'ast>) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        // Same-file borrow passthrough wrappers (`wrapper` → `process` / `do_clear`)
        // must emit a Rust ref once the callee's formal converged to borrow.
        // MutBorrowed callees (`do_clear(grid: &mut VoxelGrid)`) must stay `&mut T`
        // — shared `&T` breaks mutation passthrough (method_collision_mutation).
        // Copy scalars stay owned — Rust auto-borrows into Vec::contains (auto_ref_deref_copy).
        if param.name != "self"
            && self.func_is_pure_forwarding_delegate(func)
            && !crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && (self.param_only_forwards_to_registry_borrow_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func))
            && !self.param_passed_via_tryop_to_borrowing_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            let mut_borrow_formal = self.inferred_mut_borrowed_params.contains(&param.name)
                || matches!(
                    analyzed.inferred_ownership.get(&param.name),
                    Some(OwnershipMode::MutBorrowed)
                )
                || self.param_passed_to_mut_borrowing_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || (self
                    .global_signature_for_function(func)
                    .and_then(|sig| sig.param_types.get(sig_formal_slot(func, sig, param_idx)))
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                    || matches!(
                        self.global_signature_for_function(func).and_then(|sig| sig
                            .param_ownership
                            .get(sig_formal_slot(func, sig, param_idx))),
                        Some(OwnershipMode::MutBorrowed)
                    ));
            let type_str = if mut_borrow_formal {
                format!("&mut {}", self.type_to_rust(&param.type_))
            } else {
                self.borrowed_formal_rust_type_for_param(param, func, param_idx)
            };
            self.emitted_rust_ref_formals.insert(param.name.clone());
            if mut_borrow_formal {
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                self.inferred_borrowed_params.remove(&param.name);
                let user_arg_idx = func
                    .parameters
                    .iter()
                    .filter(|p| p.name != "self")
                    .position(|p| p.name == param.name)
                    .unwrap_or(param_idx);
                self.current_fn_emitted_mut_arg_indices.insert(user_arg_idx);
            } else {
                self.inferred_borrowed_params.insert(param.name.clone());
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
            if type_str == "&str" || type_str.starts_with("&'a str") || type_str.ends_with(" str") {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue(())
    }

    /// A formal the multipass registry already demoted to a borrow, unless the body clones or rebinds the
    /// parameter.
    pub(super) fn registry_demoted_formal(&mut self, site: FormalSite<'_, 'ast>) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        if param.name != "self"
            && self.multipass_global_ref_formal_demoted(func, param_idx)
            && !self.function_return_is_text(func)
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
            && !(self.pub_module_api_keeps_owned_string_formal(func, param)
                && crate::codegen::rust::types::is_windjammer_text_type(&param.type_))
            && !(analyzed.returned_parameters.contains(&param.name)
                && !self.is_type_copy(&param.type_))
            && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
            && !self.current_fn_forward_ref_if_params.contains(&param.name)
            && !self.current_fn_mixed_forwarder_params.contains(&param.name)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
        {
            if self.param_used_via_explicit_user_clone(func.body.as_slice(), &param.name)
                || self.param_rebound_as_mutable_local(func.body.as_slice(), &param.name)
                || self.param_explicit_clone_forwards_to_demoted_borrow_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || (crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    && self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ))
            {
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.str_ref_optimized_params.remove(&param.name);
                // Keep owned (explicit `.clone()`), but still emit `mut` when a
                // clone peels to `&mut v` into a MutBorrowed formal.
                let type_str = self.type_to_rust(&param.type_);
                let mut_prefix = if param.is_mutable
                    || self.variable_needs_mut(&param.name)
                    || self.param_explicit_clone_targets_mut_borrow_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ) {
                    "mut "
                } else {
                    ""
                };
                return Break(format!("{mut_prefix}{}: {type_str}", param.name));
            }
            let mut_borrow_formal = (self
                .global_signature_for_function(func)
                .and_then(|sig| sig.param_types.get(sig_formal_slot(func, sig, param_idx)))
                .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                || matches!(
                    self.global_signature_for_function(func).and_then(|sig| sig
                        .param_ownership
                        .get(sig_formal_slot(func, sig, param_idx))),
                    Some(OwnershipMode::MutBorrowed)
                ))
                && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                && !self.current_fn_forward_ref_if_params.contains(&param.name)
                && !self.current_fn_mixed_forwarder_params.contains(&param.name)
                && !self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                );
            let type_str = if mut_borrow_formal {
                format!("&mut {}", self.type_to_rust(&param.type_))
            } else {
                self.borrowed_formal_rust_type_for_param(param, func, param_idx)
            };
            self.emitted_rust_ref_formals.insert(param.name.clone());
            if mut_borrow_formal {
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                self.inferred_borrowed_params.remove(&param.name);
                // Record slot before early return so later callers get `mut`
                // bindings when peeling `v.clone()` → `&mut v`.
                let user_arg_idx = func
                    .parameters
                    .iter()
                    .filter(|p| p.name != "self")
                    .position(|p| p.name == param.name)
                    .unwrap_or(param_idx);
                self.current_fn_emitted_mut_arg_indices.insert(user_arg_idx);
            } else {
                self.inferred_borrowed_params.insert(param.name.clone());
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
            if type_str == "&str" || type_str.starts_with("&'a str") || type_str.ends_with(" str") {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue(())
    }

    /// `impl Into<String>` for a stored or builder-forwarded text parameter, before `&str` demotion.
    pub(super) fn early_into_string_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
    ) -> Step {
        let FormalSite { param, func, .. } = site;
        // P3.589: emit `impl Into<String>` before early `&str` demotion.
        // Bare text field assigns (`self.label = label`) intentionally skip
        // `payload_stored` so `.contains(query)` can demote — but that same
        // assign counts as readonly use and used to `return …: &str` before the
        // late Into upgrade (windjammer-ui `StatusChip::label`).
        // `keep_concrete` blocks `&str` demotion for owned free-fn formals (P3.264),
        // but must not block builder-forward Into (`render_grid` → `value_html`) —
        // Into accepts `&str` at the Rust boundary (P3.601).
        let keep_concrete_pub_free_string_early = func.parent_type.is_none()
            && self.pub_module_api_keeps_owned_string_formal(func, param);
        let builder_into_early = self.param_pub_free_string_builder_forward(func, param);
        if param.name != "self"
            && (builder_into_early
                || (!keep_concrete_pub_free_string_early
                    && self.param_should_emit_into_string_formal(func, param, payload_stored)))
        {
            self.into_string_formal_params.insert(param.name.clone());
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
            return Break(format!("{}: impl Into<String>", param.name));
        }
        Continue(())
    }

    /// What storing the parameter in an owned payload asks of the formal.
    pub(super) fn payload_facts(
        &self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
    ) -> PayloadFacts {
        let FormalSite { param, func, .. } = site;
        let moves_via_struct_init =
            self.param_moves_via_struct_literal_init(func.body.as_slice(), &param.name);
        // Store-only `Vec<u8>` formals (`from_bytes(bytes)` → `WalSegment { bytes }`)
        // emit `&Vec<u8>` + `.clone()` so FFI snapshots can borrow at the call site
        // (regression-049). `Vec<String>` / other element types stay Owned when stored in a
        // field (`with_items(items)` → `node.items = items`).
        let vec_store_borrow_ok = (payload_stored || moves_via_struct_init)
            && Self::param_type_is_byte_vec(&param.type_)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func);
        let payload_forces_owned = payload_stored && !vec_store_borrow_ok;

        // Readonly Vec formals: analyzer-converged Borrowed + `.len()`/index reads → `&Vec<T>`.
        // Runs before owned-type forcing so declaration-stub/registry Owned cannot block demotion.
        let runtime_wj_owned_keep_owned = param.name != "self"
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && (Self::param_type_is_vec_container(&param.type_)
                || matches!(&param.type_, Type::Custom(_)))
            && !self.is_type_copy(&param.type_)
            && self.param_runtime_wj_owned_rust_borrowed_forces_owned_formal(
                func.body.as_slice(),
                &param.name,
                func,
            );
        // P3.609: discard-only stubs (`let _ = data`) keep Owned `Vec`
        // (engine `add(..., vec![…])` must not become `&vec![…]`).
        let vec_discard_only_keeps_owned = self.param_is_vec_discard_only_stub(func, param);
        PayloadFacts {
            moves_via_struct_init,
            vec_store_borrow_ok,
            payload_forces_owned,
            runtime_wj_owned_keep_owned,
            vec_discard_only_keeps_owned,
        }
    }

    /// A `Vec` the body only reads is `&Vec<T>`.
    pub(super) fn readonly_vec_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload: PayloadFacts,
    ) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let PayloadFacts {
            payload_forces_owned,
            runtime_wj_owned_keep_owned,
            vec_discard_only_keeps_owned,
            ..
        } = payload;
        if param.name != "self"
            && Self::param_type_is_vec_container(&param.type_)
            && !payload_forces_owned
            && !runtime_wj_owned_keep_owned
            && !vec_discard_only_keeps_owned
            && !self.param_passes_to_wj_owned_sibling_call(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_consumed_as_for_loop_iterable(func.body.as_slice(), &param.name)
            // P3.298: returned / mutated Vec (`mut out` + `out.push` + `return out`)
            // must stay owned — `push` was miscounted as readonly via MethodCall walk.
            && !analyzed.returned_parameters.contains(&param.name)
            && !analyzed.mutated_parameters.contains(&param.name)
            && !self.param_must_not_demote_to_shared_borrow(&param.name, analyzed, None)
            && self.param_has_readonly_expression_use(
                func.body.as_slice(),
                &param.name,
            )
            && (matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Borrowed)
            ) || self.inferred_borrowed_params.contains(&param.name))
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue(())
    }

    /// A user type the body only reads is `&T`. Goes on with whether a borrowing callee in another module
    /// keeps the formal owned.
    pub(super) fn readonly_aggregate_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_forces_owned: bool,
    ) -> Step<bool> {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        // Readonly Custom aggregate formals: analyzer Borrowed → `&T` (get_sum node, LsmEngine key).
        let multiparam_store_keeps_owned_early =
            self.param_multiparam_store_keeps_owned_key_formal(param, func);
        let tuple_discard_keeps_owned_early =
            self.param_only_used_in_discarding_let_binding(func.body.as_slice(), &param.name, func)
                && !self.param_only_used_as_bare_id_in_discarding_tuple(
                    func.body.as_slice(),
                    &param.name,
                    func,
                );
        // opaque cross-module `&T` wrappers keep owned outer formals.
        // P3.669: pure Custom→same-type shared-ref forwarders demote instead.
        let cross_module_borrow_keep_owned = param.name != "self"
            && matches!(&param.type_, Type::Custom(_))
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.is_type_copy(&param.type_)
            && self.param_cross_module_borrowed_callee_keeps_owned_formal(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_pure_custom_same_type_shared_ref_should_demote(param, func);
        if param.name != "self"
            && matches!(&param.type_, Type::Custom(_))
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.is_type_copy(&param.type_)
            && !payload_forces_owned
            && !multiparam_store_keeps_owned_early
            && !tuple_discard_keeps_owned_early
            && !cross_module_borrow_keep_owned
            && !self.param_single_arg_owned_self_or_field_forward(param, func)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_has_field_or_index_move_binding(&param.name)
            && matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Borrowed)
            )
            && self.inferred_borrowed_params.contains(&param.name)
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue(cross_module_borrow_keep_owned)
    }

    /// Map and set lookup keys, reads inside a loop, and a single argument handed to an owned formal.
    pub(super) fn map_key_or_loop_read_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_forces_owned: bool,
    ) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        // Map/set key lookup formals (`self.quests.get(id)`) demote to `&Key` before
        // single-arg owned forward — stale engine metadata Owned must not beat borrow.
        let field_move_forces_owned_early = self.param_has_field_or_index_move_binding(&param.name);
        let map_key_borrow_forward_early = param.name != "self"
            && matches!(&param.type_, Type::Custom(_))
            && !self.is_type_copy(&param.type_)
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.param_only_forwarded_to_map_key_callee(func.body.as_slice(), &param.name, func)
            && !self.param_multiparam_store_keeps_owned_key_formal(param, func)
            && !payload_forces_owned
            && !field_move_forces_owned_early;
        if map_key_borrow_forward_early {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            return Break(format!("{}: {}", param.name, type_str));
        }

        // HashMap<string,_>::get(key) — text keys demote to `&str` (no `get(&key)`).
        let text_map_key_borrow_forward = param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.param_only_forwarded_to_map_key_callee(func.body.as_slice(), &param.name, func)
            && !self.param_multiparam_store_keeps_owned_key_formal(param, func)
            && !payload_forces_owned
            && !field_move_forces_owned_early;
        if text_map_key_borrow_forward {
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.str_ref_optimized_params.insert(param.name.clone());
            return Break(format!("{}: &str", param.name));
        }

        if param.name != "self"
            && self.inferred_borrowed_params.contains(&param.name)
            && !self.inferred_mut_borrowed_params.contains(&param.name)
            && !matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::MutBorrowed)
            )
            && !analyzed.mutated_parameters.contains(&param.name)
            && !payload_forces_owned
            && Self::param_is_used_inside_loop_body(func.body.as_slice(), &param.name)
            && !self.is_type_copy(&param.type_)
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            return Break(format!("{}: {}", param.name, type_str));
        }

        if param.name != "self" && self.param_single_arg_owned_self_or_field_forward(param, func) {
            return Break(format!(
                "{}: {}",
                param.name,
                self.type_to_rust(&param.type_)
            ));
        }
        Continue(())
    }
}
