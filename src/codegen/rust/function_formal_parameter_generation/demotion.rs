//! What the body does with a parameter, what keeps it owned, and the inferred borrow.

use super::{DemotionFacts, FormalSite, KeepOwnedFacts, PayloadFacts, Step};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;
use std::ops::ControlFlow::{Break, Continue};

impl<'ast> CodeGenerator<'ast> {
    /// What the body does with the parameter, for the demotion rules that follow. Decides map and set
    /// lookup keys on the way.
    pub(super) fn demotion_facts<'a>(
        &mut self,
        site: FormalSite<'a, 'ast>,
        payload_forces_owned: bool,
    ) -> Step<DemotionFacts<'a>> {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        // SMART STRING INFERENCE: Prefer IR-confirmed param types when cutover is on.
        let inferred_type = if payload_forces_owned
            || matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Owned)
            )
            || self.param_ownership_for_formal_demotion(&param.name, analyzed)
                == Some(OwnershipMode::Owned)
        {
            &param.type_
        } else {
            self.get_effective_param_type(param_idx, param, analyzed)
        };

        // E0053: Trait impl formal parameters must match the trait item. Plain `string` in
        // source is owned `String` — do not emit `&str` from str_ref inference on the impl.
        let is_owned_string_decl = matches!(&param.type_, Type::String)
            || matches!(&param.type_, Type::Custom(name) if name == "string");

        let converged_analyzer_borrow = matches!(
            analyzed.inferred_ownership.get(&param.name),
            Some(OwnershipMode::Borrowed)
        ) || self.str_ref_optimizable_param(analyzed, &param.name);

        let field_move_forces_owned = self.param_has_field_or_index_move_binding(&param.name);
        let multiparam_store_keeps_owned =
            self.param_multiparam_store_keeps_owned_key_formal(param, func);
        let tuple_discard_keeps_owned =
            self.param_only_used_in_discarding_let_binding(func.body.as_slice(), &param.name, func)
                && !self.param_only_used_as_bare_id_in_discarding_tuple(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !(Self::param_type_is_vec_container(&param.type_)
                    && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                    && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func));
        let map_key_borrow_forward = matches!(&param.type_, Type::Custom(_))
            && !self.is_type_copy(&param.type_)
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.param_only_forwarded_to_map_key_callee(func.body.as_slice(), &param.name, func)
            && !multiparam_store_keeps_owned
            && !payload_forces_owned
            && !field_move_forces_owned;
        // Map/set key lookup formals (`self.quests.get(id)`) demote to `&Key` even when
        // stale engine metadata marks the param Owned (`QuestManager::is_quest_active`).
        if param.name != "self" && map_key_borrow_forward {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            return Break(format!("{}: {}", param.name, type_str));
        }
        let field_proj_readonly = self.param_only_used_via_field_or_index_projection(
            func.body.as_slice(),
            &param.name,
        ) && !field_move_forces_owned
        && !multiparam_store_keeps_owned
        && !tuple_discard_keeps_owned
        && !self.param_has_owning_method_use(
            func.body.as_slice(),
            &param.name,
            func,
        ) && !payload_forces_owned
            // Field/index *writes* still look like projection-only; exclude mutated
            // / MutBorrowed formals so they stay `&mut T` (not shared `&T`).
            && !matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::MutBorrowed)
            )
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name));
        Continue(DemotionFacts {
            inferred_type,
            is_owned_string_decl,
            converged_analyzer_borrow,
            field_move_forces_owned,
            multiparam_store_keeps_owned,
            tuple_discard_keeps_owned,
            map_key_borrow_forward,
            field_proj_readonly,
        })
    }

    /// What keeps the formal owned against a demotion: payload stores, runtime `AsRef` callees, moves and
    /// the solved ownership.
    pub(super) fn keep_owned_facts(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload_stored: bool,
        payload: PayloadFacts,
        demotion: DemotionFacts<'_>,
        cross_module_borrow_keep_owned: bool,
    ) -> KeepOwnedFacts {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let PayloadFacts {
            vec_store_borrow_ok,
            payload_forces_owned,
            runtime_wj_owned_keep_owned,
            ..
        } = payload;
        let DemotionFacts {
            field_move_forces_owned,
            multiparam_store_keeps_owned,
            tuple_discard_keeps_owned,
            map_key_borrow_forward,
            field_proj_readonly,
            ..
        } = demotion;
        let borrow_delegation = self.param_should_emit_borrowed_delegation_formal(param, func)
            && !self.param_single_arg_owned_self_or_field_forward(param, func);
        // Shared `&T` is reusable across multiple borrowing call sites
        // (`FpsCamera::update` → `depenetrate` + `collides`). Multi-stmt only
        // forces Owned when the param is moved into owning callees / kept owned.
        let multi_stmt_shared_borrow_ok = self.inferred_borrowed_params.contains(&param.name)
            && self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func)
            && self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func);
        // Multiparam store-forward borrow (`apply_patch_put` → `&Key` + clone) must
        // not undo real payload stores (`self.components.push(component)`, enum
        // variants). Those stay Owned.
        let payload_forces_owned = payload_forces_owned && (!borrow_delegation || payload_stored);
        // Runtime AsRef modules keep owned `string` + call-site borrow only when
        // callees do not already expect a borrow (fs AsRef<Path> demotes).
        let asref_runtime_keep_owned =
            crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                && !self.str_ref_optimizable_param(analyzed, &param.name)
                && self.param_asref_runtime_forces_owned_formal(
                    func.body.as_slice(),
                    &param.name,
                    func,
                );
        if asref_runtime_keep_owned || runtime_wj_owned_keep_owned || cross_module_borrow_keep_owned
        {
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
        }
        // Analyzer Owned must not block demotion for field-projection-only Custom
        // params, store-only Vec constructors, or borrowed-delegation formals.
        let demotion_ownership = self.param_ownership_for_formal_demotion(&param.name, analyzed);
        let analyzer_or_ir_owned = payload_forces_owned
            || field_move_forces_owned
            || multiparam_store_keeps_owned
            || tuple_discard_keeps_owned
            || asref_runtime_keep_owned
            || runtime_wj_owned_keep_owned
            || cross_module_borrow_keep_owned
            || (matches!(demotion_ownership, Some(OwnershipMode::Owned))
                && !field_proj_readonly
                && !vec_store_borrow_ok
                && !borrow_delegation
                && !map_key_borrow_forward
                // Codegen promoted to borrow via callee forwarding — do not let
                // stale analyzer Owned block `&T` formals (static method passthrough).
                && !self.inferred_borrowed_params.contains(&param.name)
                && !self.param_only_forwards_to_registry_borrow_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ));
        KeepOwnedFacts {
            borrow_delegation,
            multi_stmt_shared_borrow_ok,
            payload_forces_owned,
            asref_runtime_keep_owned,
            analyzer_or_ir_owned,
        }
    }

    /// The inferred borrow, for a parameter nothing keeps owned.
    pub(super) fn inferred_borrow_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        payload: PayloadFacts,
        demotion: DemotionFacts<'_>,
        keep: KeepOwnedFacts,
    ) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let PayloadFacts {
            moves_via_struct_init,
            vec_store_borrow_ok,
            vec_discard_only_keeps_owned,
            ..
        } = payload;
        let DemotionFacts {
            converged_analyzer_borrow,
            field_proj_readonly,
            ..
        } = demotion;
        let KeepOwnedFacts {
            borrow_delegation,
            multi_stmt_shared_borrow_ok,
            analyzer_or_ir_owned,
            ..
        } = keep;
        if param.name != "self"
            && !analyzer_or_ir_owned
            && !vec_discard_only_keeps_owned
            && !self.param_single_arg_owned_self_or_field_forward(param, func)
            && !self.in_trait_impl
            // Pub crate API: keep WJ `string` owned even when unused / analyzer Borrowed
            // so cross-module callers can pass `req.path` without racing `&str` demotion.
            && !(self.pub_module_api_keeps_owned_string_formal(func, param)
                && crate::codegen::rust::types::is_windjammer_text_type(&param.type_))
            && !self.param_must_not_demote_to_shared_borrow(&param.name, analyzed, None)
            && !analyzed.field_extract_parameters.contains(&param.name)
            && !analyzed.returned_parameters.contains(&param.name)
            // Consuming / owned-self methods (`resp.header(...)`) require owned formals.
            && !self.param_has_owning_method_use(
                func.body.as_slice(),
                &param.name,
                func,
            )
            // Multiparam store forwards (`apply_patch_put` → `apply_put`) store via
            // owned callees; still emit `&Key` + clone (regression-047 full store layout).
            && (!(moves_via_struct_init && !vec_store_borrow_ok) || borrow_delegation)
            && !self.is_type_copy(&param.type_)
            && !matches!(
                &param.type_,
                Type::Reference(_) | Type::MutableReference(_)
            )
            && (!self.func_is_pure_forwarding_delegate(func)
                || self.param_passed_to_borrowing_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || self.param_only_forwards_to_registry_borrow_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ))
            // Multiple call sites block demotion only when the param must stay
            // Owned (moved into several owning callees). Analyzer Borrowed / codegen
            // promote of pure borrowing forwards means shared `&T` — reusable across
            // `FpsCamera::depenetrate` + `collides`.
            && (!self.param_passed_from_multiple_statements(
                func.body.as_slice(),
                &param.name,
                func,
            ) || borrow_delegation
                || converged_analyzer_borrow
                || multi_stmt_shared_borrow_ok)
            // Multiparam store forwards (`apply_patch_put`) compute borrow_delegation
            // despite nested if/else uses — do not let forward-ref keep-owned block
            // the demotion that borrow_delegation already approved (dogfood full store).
            && (!self.param_has_forward_ref_keep_owned(
                func.body.as_slice(),
                &param.name,
                func,
            ) || borrow_delegation)
            && (!self.current_fn_forward_ref_if_params.contains(&param.name)
                || borrow_delegation)
            && (!self.current_fn_mixed_forwarder_params.contains(&param.name)
                || borrow_delegation)
            && (!self.param_passes_to_wj_owned_sibling_call(
                func.body.as_slice(),
                &param.name,
                func,
            ) || borrow_delegation)
            // Key-facade keep-owned must not block asymmetric field-projection
            // params (`value.data.len()` → `&Value` beside owned Key) or
            // borrowed-delegation formals. Avoid `param_keeps_owned_*` here — it
            // re-enters `param_should_emit_borrowed_delegation_formal`.
            && (field_proj_readonly
                || borrow_delegation
                || !self.current_struct_name.as_ref().is_some_and(|sn| {
                    self.struct_is_owned_engine_key_facade(sn, param)
                }))
            && !self.is_collection_key_owned_param(param, func)
            && !self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && self.param_supports_borrowed_formal(site, payload, demotion, keep)
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            if crate::debug_env::enabled("WJ_DEBUG_FORMAL") && param.name != "self" {
                crate::neprintln!(
                    "[FORMAL-BORROW] fn={} param={} type_str={}",
                    func.name,
                    param.name,
                    type_str
                );
            }
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            if type_str == "&str" || type_str.starts_with("&'a str") || type_str.ends_with(" str") {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue(())
    }

    /// Whether something the body does, or a borrowing callee, asks for the borrow.
    fn param_supports_borrowed_formal(
        &self,
        site: FormalSite<'_, 'ast>,
        payload: PayloadFacts,
        demotion: DemotionFacts<'_>,
        keep: KeepOwnedFacts,
    ) -> bool {
        let FormalSite { param, func, .. } = site;
        let PayloadFacts {
            vec_store_borrow_ok,
            ..
        } = payload;
        let DemotionFacts {
            converged_analyzer_borrow,
            map_key_borrow_forward,
            field_proj_readonly,
            ..
        } = demotion;
        let KeepOwnedFacts {
            borrow_delegation,
            multi_stmt_shared_borrow_ok,
            ..
        } = keep;
        borrow_delegation
            // Analyzer Borrowed: text, Copy *aggregates*, and Custom types
            // forwarded to borrowing callees (FpsCamera::update grid → &VoxelGrid).
            // Never demote Copy scalars (`int`/`float`/`bool`) — literals must
            // call by value (`status_html(2, 1)`), not `&i64`.
            // Trait impls / payload stores / key facades are gated above.
            || (converged_analyzer_borrow
                && (crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    || (self.is_type_copy(&param.type_)
                        && !crate::type_classification::is_copy_pass_by_value_formal(
                            &param.type_,
                        )
                        && field_proj_readonly)
                    || (matches!(&param.type_, Type::Custom(_))
                        && !self.is_type_copy(&param.type_))
                    || Self::param_type_is_vec_container(&param.type_)))
            || field_proj_readonly
            || map_key_borrow_forward
            || vec_store_borrow_ok
            || self.param_only_forwards_to_registry_borrow_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            || (self.inferred_borrowed_params.contains(&param.name)
                && (!self.param_is_single_arg_call_only_delegate(param, func)
                    || self.param_passed_to_borrowing_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ))
                && (!self.param_passed_from_multiple_statements(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) || converged_analyzer_borrow
                    || multi_stmt_shared_borrow_ok))
    }

    /// The type the formal is printed from: the source type where a contract keeps it owned, else the
    /// inferred one.
    pub(super) fn source_or_inferred_type<'a>(
        &self,
        site: FormalSite<'a, 'ast>,
        payload: PayloadFacts,
        demotion: DemotionFacts<'a>,
        keep: KeepOwnedFacts,
        cross_module_borrow_keep_owned: bool,
    ) -> &'a Type {
        let FormalSite { param, func, .. } = site;
        let PayloadFacts {
            runtime_wj_owned_keep_owned,
            ..
        } = payload;
        let DemotionFacts {
            inferred_type,
            is_owned_string_decl,
            ..
        } = demotion;
        let KeepOwnedFacts {
            asref_runtime_keep_owned,
            ..
        } = keep;
        if (asref_runtime_keep_owned
            || runtime_wj_owned_keep_owned
            || cross_module_borrow_keep_owned)
            && param.name != "self"
        {
            &param.type_
        } else if self.in_trait_impl && param.name != "self" && is_owned_string_decl {
            &param.type_
        } else if param.name != "self" && self.is_collection_key_owned_param(param, func) {
            &param.type_
        } else if param.name != "self"
            && matches!(inferred_type, Type::Reference(_))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && self.is_type_copy(&param.type_)
            && !self.inferred_borrowed_params.contains(&param.name)
        {
            // Copy aggregate: spurious Reference from ref analysis — emit by-value
            // unless field-enum-match kept an active borrow (bug_copy_vec3).
            &param.type_
        } else if param.name != "self"
            && matches!(inferred_type, Type::Reference(_))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_type_copy(&param.type_)
            && self.param_passed_to_owned_self_method_arg(func.body.as_slice(), &param.name, func)
        {
            &param.type_
        } else if param.name != "self"
            && matches!(inferred_type, Type::Reference(_))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_type_copy(&param.type_)
            && self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            &param.type_
        } else if param.name != "self"
            && matches!(inferred_type, Type::Reference(_))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_type_copy(&param.type_)
            && (self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ) || self
                .current_struct_name
                .as_ref()
                .is_some_and(|sn| self.param_keeps_owned_engine_key_facade(sn, param, func)))
        {
            &param.type_
        } else if param.name != "self"
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_type_copy(&param.type_)
            && (self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                || self.current_fn_mixed_forwarder_params.contains(&param.name)
                || self.current_fn_forward_ref_if_params.contains(&param.name)
                || self.param_passes_to_wj_owned_sibling_call(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                || self.param_passed_from_multiple_statements(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ))
        {
            &param.type_
        } else {
            inferred_type
        }
    }
}
