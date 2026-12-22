//! The ownership of an inferred formal: solver or registry first, then the contracts that correct it,
//! in order.

use super::{ContractFacts, FormalFacts, FormalSite, RegistryFacts, Step};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::formal_slot::sig_formal_slot;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;
use std::ops::ControlFlow::{Break, Continue};

impl<'ast> CodeGenerator<'ast> {
    /// The type for the ownership the solver, the registry and the contracts of the body agree on.
    pub(super) fn solved_mode_type(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> Step<String> {
        let FormalSite {
            param, analyzed, ..
        } = site;
        let FormalFacts { formal_type, .. } = facts;
        // Apply ownership from IR solver (or legacy analyzer when cutover off).
        let (registry, mut ownership_mode) = self.initial_ownership_mode(site);
        ownership_mode = self.contract_ownership_mode(site, ownership_mode);
        if !self.ir_cutover.ownership {
            ownership_mode = self.pre_cutover_ownership_mode(site, facts, registry, ownership_mode);
        }
        ownership_mode = self.stored_ownership_mode(site, ownership_mode);
        ownership_mode = self.delegation_ownership_mode(site, facts, ownership_mode);
        ownership_mode = self.trait_and_discard_ownership_mode(site, facts, ownership_mode);
        let copy_aggregate_ref_formal = self.copy_aggregate_reference(site, facts, ownership_mode);
        let contract = self.contract_facts(site, facts, ownership_mode);
        ownership_mode = self.converged_ownership_mode(site, facts, contract, ownership_mode);
        ownership_mode = self.mutated_ownership_mode(site, facts, contract, ownership_mode);
        ownership_mode = self.text_ownership_mode(site, facts, ownership_mode);
        ownership_mode =
            self.signature_restored_ownership_mode(site, facts, registry, contract, ownership_mode);
        if self.in_trait_impl
            && param.name != "self"
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
        {
            return Break(self.format_trait_impl_owned_formal(param, analyzed));
        }
        Continue(
            copy_aggregate_ref_formal.unwrap_or_else(|| match ownership_mode {
                OwnershipMode::Owned => self.owned_mode_type(site, facts),
                OwnershipMode::MutBorrowed => self.mut_borrowed_mode_type(site, facts, registry),
                OwnershipMode::Borrowed
                    if {
                        let bare = match formal_type {
                            Type::Reference(inner) | Type::MutableReference(inner) => {
                                inner.as_ref()
                            }
                            other => other,
                        };
                        self.is_type_copy(bare) || self.is_type_copy(formal_type)
                    } =>
                {
                    self.borrowed_copy_type(site, facts)
                }
                OwnershipMode::Borrowed => self.borrowed_mode_type(site, facts, ownership_mode),
            }),
        )
    }

    /// The solved ownership, corrected by a converged registry entry and by single-argument forwarding.
    fn initial_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
    ) -> (RegistryFacts, OwnershipMode) {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let registry_sig = func
            .parent_type
            .as_ref()
            .map(|pt| format!("{pt}::{}", func.name))
            .and_then(|key| self.get_signature_with_global(&key).cloned())
            .or_else(|| self.get_signature_with_global(&func.name).cloned());
        let registry_ownership = registry_sig.as_ref().and_then(|sig| {
            sig.param_ownership
                .get(sig_formal_slot(func, sig, param_idx))
                .copied()
        });
        let registry_stale_engine_owned = registry_sig.as_ref().is_some_and(|sig| {
            crate::codegen::rust::signature_promotion::param_is_stale_engine_owned_stub(
                sig, param_idx,
            )
        });
        let mut ownership_mode = self
            .param_ownership_for_formal_demotion(&param.name, analyzed)
            .or_else(|| analyzed.inferred_ownership.get(&param.name).copied())
            .or(registry_ownership)
            .unwrap_or(OwnershipMode::Owned);
        if self.in_trait_impl
            && param.name != "self"
            && (matches!(&param.type_, Type::String)
                || matches!(
                    &param.type_,
                    Type::Custom(name) if name == "string"
                ))
        {
            ownership_mode = OwnershipMode::Owned;
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
        }
        // Converged registry MutBorrowed/Borrowed beats stale analyzed Owned
        // (cross-module Copy passthrough: update_direction → normalize).
        // Never let stale engine Owned win over body Borrowed (QuestId keys).
        if let Some(reg) = registry_ownership {
            let trait_impl_owned_string_formal = self.in_trait_impl
                && param.name != "self"
                && (matches!(&param.type_, Type::String)
                    || matches!(
                        &param.type_,
                        Type::Custom(name) if name == "string"
                    ));
            if matches!(reg, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
                && matches!(ownership_mode, OwnershipMode::Owned)
                && !trait_impl_owned_string_formal
            {
                ownership_mode = reg;
            } else if matches!(reg, OwnershipMode::Owned)
                && registry_stale_engine_owned
                && matches!(
                    analyzed.inferred_ownership.get(&param.name),
                    Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
                )
            {
                ownership_mode = analyzed.inferred_ownership[&param.name];
            }
        }

        // Single-arg forwarder: keep owned only when the callee truly
        // takes owned. Never clobber converged MutBorrowed/Borrowed
        // (cross-module Copy passthrough: update_direction → normalize).
        if !matches!(
            ownership_mode,
            OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
        ) && self.param_is_single_arg_call_only_delegate(param, func)
            && !self.param_passed_to_mut_borrowing_callee(func.body.as_slice(), &param.name, func)
            && (self.param_passed_to_owned_non_copy_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            ) || (!self.param_passed_to_borrowing_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ) && !self.param_only_forwards_to_registry_borrow_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )))
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
        }
        (
            RegistryFacts {
                registry_ownership,
                registry_stale_engine_owned,
            },
            ownership_mode,
        )
    }

    /// Contracts of the body: mutation, engine key facades, field extraction, returns, owned callees and
    /// `if` moves.
    fn contract_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        if matches!(
            analyzed.inferred_ownership.get(&param.name),
            Some(OwnershipMode::MutBorrowed)
        ) && !analyzed.returned_parameters.contains(&param.name)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            ownership_mode = OwnershipMode::MutBorrowed;
        } else if analyzed.mutated_parameters.contains(&param.name)
            && !analyzed.returned_parameters.contains(&param.name)
            && !param.is_mutable
        {
            ownership_mode = OwnershipMode::MutBorrowed;
        }

        if self
            .current_struct_name
            .as_ref()
            .is_some_and(|sn| self.param_keeps_owned_engine_key_facade(sn, param, func))
        {
            ownership_mode = OwnershipMode::Owned;
        }

        // Field-extract returns (`key.bytes` / `msg.payload`) need an owned
        // formal so the body can move the field; call sites clone when the
        // binding is reused (regression-044/045).
        if analyzed.field_extract_parameters.contains(&param.name)
            && !self.is_type_copy(&param.type_)
        {
            ownership_mode = OwnershipMode::Owned;
        }

        // Directly returned params must stay owned (identity / transform APIs).
        // Exception: associated WJ `string` identity → `&str` + `.to_string()`.
        if analyzed.returned_parameters.contains(&param.name) && !self.is_type_copy(&param.type_) {
            if self.associated_text_identity_return_may_borrow(func, param, analyzed) {
                ownership_mode = OwnershipMode::Borrowed;
                self.inferred_borrowed_params.insert(param.name.clone());
                self.str_ref_optimized_params.insert(param.name.clone());
            } else {
                ownership_mode = OwnershipMode::Owned;
            }
        }

        if matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && (self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
                || self.param_only_forwards_to_emitted_owned_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ))
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_mut_borrowed_params.remove(&param.name);
        }

        if matches!(ownership_mode, OwnershipMode::Borrowed)
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_borrowed_params.remove(&param.name);
            self.str_ref_optimized_params.remove(&param.name);
        }

        if self.param_used_in_if_with_condition_and_branches(func.body.as_slice(), &param.name)
            || self.param_used_in_if_else_both_branches(func.body.as_slice(), &param.name)
            || self.body_forwards_param_in_if_condition(&param.name, func)
            || self.current_fn_forward_ref_if_params.contains(&param.name)
        {
            // Owned binding for if/else move semantics — but never demote
            // an already-inferred borrow/mut-borrow (readonly or mutated).
            if !matches!(
                ownership_mode,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            ) {
                ownership_mode = OwnershipMode::Owned;
            }
        }

        if !self.is_type_copy(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !matches!(
                ownership_mode,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            )
            && (self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                || self.current_fn_mixed_forwarder_params.contains(&param.name))
        {
            ownership_mode = OwnershipMode::Owned;
        }
        ownership_mode
    }

    /// Ownership without the IR cutover: analyzer borrows, converged registry entries, `Copy` aggregates
    /// and field mutation.
    fn pre_cutover_ownership_mode(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        registry: RegistryFacts,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            cross_module_borrow_keep_owned,
            formal_type,
            ..
        } = facts;
        let RegistryFacts {
            registry_ownership,
            registry_stale_engine_owned,
        } = registry;
        if !cross_module_borrow_keep_owned && self.inferred_borrowed_params.contains(&param.name) {
            ownership_mode = OwnershipMode::Borrowed;
        } else if self.inferred_mut_borrowed_params.contains(&param.name) {
            ownership_mode = OwnershipMode::MutBorrowed;
        }

        // Converged registry Owned wins over stale first-pass borrow hints
        // (e.g. imported Copy Vec3 with only field reads).
        // Stale engine Owned (QuestId on is_quest_active) must not beat
        // body-converged Borrowed map-key formals.
        if registry_ownership == Some(OwnershipMode::Owned)
            && !registry_stale_engine_owned
            && !matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
            )
        {
            ownership_mode = OwnershipMode::Owned;
        }

        // Copy aggregates pass by value unless the analyzer kept an active
        // borrow (field-enum-match) or mutation (`&mut T`). Stale registry
        // `Reference(T)` alone must not emit `&Vec3` formals.
        if self.is_type_copy(formal_type)
            && !crate::type_classification::is_copy_pass_by_value_formal(formal_type)
            && !self.inferred_borrowed_params.contains(&param.name)
            && ownership_mode != OwnershipMode::MutBorrowed
            && !self.inferred_mut_borrowed_params.contains(&param.name)
            && !analyzed.mutated_parameters.contains(&param.name)
        {
            ownership_mode = OwnershipMode::Owned;
        }

        if self.is_collection_key_owned_param(param, func) {
            ownership_mode = OwnershipMode::Owned;
        }

        if !self.is_type_copy(formal_type)
            && self.param_passed_to_owned_self_method_arg(func.body.as_slice(), &param.name, func)
        {
            ownership_mode = OwnershipMode::Owned;
        }

        // Field mutation on params requires &mut when the body mutates fields.
        if !self.in_trait_impl
            && !analyzed.returned_parameters.contains(&param.name)
            && analyzed.mutated_parameters.contains(&param.name)
            && self.variable_needs_mut(&param.name)
            && !param.is_mutable
        // `mut p: P` is the callee's own copy (SPEC-OWN-008)
        {
            ownership_mode = OwnershipMode::MutBorrowed;
        }
        ownership_mode
    }

    /// A stored parameter is owned; a map or set lookup key is borrowed.
    fn stored_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite { param, func, .. } = site;
        if self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
            && !self.param_should_emit_borrowed_delegation_formal(param, func)
        {
            ownership_mode = OwnershipMode::Owned;
        }

        if self.param_moves_via_struct_literal_init(func.body.as_slice(), &param.name)
            && !self.param_should_emit_borrowed_delegation_formal(param, func)
        {
            ownership_mode = OwnershipMode::Owned;
        }

        if self.param_multiparam_store_keeps_owned_key_formal(param, func) {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
        } else if matches!(&param.type_, Type::Custom(_))
            && !self.is_type_copy(&param.type_)
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && (self.param_only_forwarded_to_map_key_callee(
                func.body.as_slice(),
                &param.name,
                func,
            ))
        {
            ownership_mode = OwnershipMode::Borrowed;
            self.inferred_borrowed_params.insert(param.name.clone());
        }
        ownership_mode
    }

    /// Delegation wrappers borrow what their callees borrow, or take `&mut T` for an inferred mutable
    /// borrow.
    fn delegation_ownership_mode(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            cross_module_borrow_keep_owned,
            converged_analyzer_borrow,
            ..
        } = facts;
        // Pure delegation wrappers keep &T formals when the body only
        // forwards to borrowing callees (dogfood LsmEngine::get), even under IR cutover.
        // Never demote mutated / MutBorrowed params: `c.increment()` (&mut self)
        // is a borrowing callee, but the formal must be `&mut T` (or owned mut),
        // not shared `&T`.
        if !self.param_must_not_demote_to_shared_borrow(&param.name, analyzed, Some(ownership_mode))
            && !cross_module_borrow_keep_owned
            && !self.is_type_copy(&param.type_)
            && !analyzed.field_extract_parameters.contains(&param.name)
            && !analyzed.returned_parameters.contains(&param.name)
            && (!self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                || self.param_should_emit_borrowed_delegation_formal(param, func))
            && (!self.param_moves_via_struct_literal_init(func.body.as_slice(), &param.name)
                || self.param_should_emit_borrowed_delegation_formal(param, func))
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.func_is_pure_forwarding_delegate(func)
            && !self.param_passed_from_multiple_statements(func.body.as_slice(), &param.name, func)
            && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
            && !self.current_fn_mixed_forwarder_params.contains(&param.name)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !self.current_struct_name.as_ref().is_some_and(|sn| {
                self.param_keeps_owned_engine_key_facade(sn, param, func)
                    && !self.param_only_used_via_field_or_index_projection(
                        func.body.as_slice(),
                        &param.name,
                    )
            })
            && !self.is_collection_key_owned_param(param, func)
            && !self.param_is_single_arg_call_only_delegate(param, func)
            && !self.param_multiparam_store_keeps_owned_key_formal(param, func)
            && (self.inferred_borrowed_params.contains(&param.name)
                || (converged_analyzer_borrow
                    && (crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                        || (self.is_type_copy(&param.type_)
                            && !crate::type_classification::is_copy_pass_by_value_formal(
                                &param.type_,
                            ))
                        || self.param_should_emit_borrowed_delegation_formal(param, func)))
                || self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func))
        {
            ownership_mode = OwnershipMode::Borrowed;
        } else if !self.is_type_copy(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !analyzed.returned_parameters.contains(&param.name)
            && !self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
            && !self.current_fn_mixed_forwarder_params.contains(&param.name)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && self.inferred_mut_borrowed_params.contains(&param.name)
            && !param.is_mutable
        // `mut s: S` is the callee's own copy (SPEC-OWN-008)
        {
            // Mutated+returned formals stay Owned (IR/solver lattice);
            // do not re-demote from `inferred_mut_borrowed_params`.
            ownership_mode = OwnershipMode::MutBorrowed;
        }
        ownership_mode
    }

    /// A trait impl takes the ownership of the trait item; a discarded projection keeps the source
    /// ownership.
    fn trait_and_discard_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            param_idx,
            func,
            ..
        } = site;
        let FormalFacts {
            trait_impl_owned_string,
            ..
        } = facts;
        // E0053 FIX: Trait impl parameters MUST match the trait
        // definition's parameter types exactly. Look up the trait's
        // method signature and use its ownership for each parameter.
        if trait_impl_owned_string {
            ownership_mode = OwnershipMode::Owned;
        } else if self.in_trait_impl {
            if let Some(trait_own) = self
                .current_trait_impl_name
                .as_ref()
                .and_then(|trait_name| {
                    let methods = self
                        .analyzed_trait_methods
                        .get(trait_name.as_str())
                        .or_else(|| {
                            trait_name
                                .rfind("::")
                                .map(|i| &trait_name[i + 2..])
                                .and_then(|key| self.analyzed_trait_methods.get(key))
                        });
                    methods.and_then(|m| {
                        m.get(func.name.as_str()).and_then(|trait_fn| {
                            // Use position-based lookup: impl param names
                            // may differ from trait (e.g., ctx vs app).
                            trait_fn
                                .decl
                                .parameters
                                .get(param_idx)
                                .and_then(|trait_param| {
                                    trait_fn.inferred_ownership.get(&trait_param.name).copied()
                                })
                                .or_else(|| trait_fn.inferred_ownership.get(&param.name).copied())
                        })
                    })
                })
            {
                ownership_mode = trait_own;
            } else if param.name != "self"
                && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            {
                // Cross-file trait body not yet analyzed — bare source
                // types stay owned (E0053).
                ownership_mode = OwnershipMode::Owned;
                self.inferred_borrowed_params.remove(&param.name);
                self.inferred_mut_borrowed_params.remove(&param.name);
            }
        }

        // Tuple-discard with field projection keeps owned engine Key
        // formals; bare-id discards already returned as `&T` above.
        if ownership_mode != OwnershipMode::Owned
            && self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_only_used_as_bare_id_in_discarding_tuple(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !((matches!(&param.type_, Type::Vec(_))
                || matches!(
                    &param.type_,
                    Type::Parameterized(name, _) if name == "Vec"
                ))
                && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func))
        {
            ownership_mode = OwnershipMode::Owned;
        }
        ownership_mode
    }

    /// `&T` for a `Copy` aggregate whose borrow the registry and the body agree on.
    fn copy_aggregate_reference(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        ownership_mode: OwnershipMode,
    ) -> Option<String> {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts { formal_type, .. } = facts;
        let registry_param_ty = self
            .get_signature_with_global(&func.name)
            .and_then(|s| s.param_types.get(param_idx).cloned())
            .or_else(|| analyzed.inferred_param_types.get(param_idx).cloned());
        if self.in_trait_impl {
            None
        } else {
            registry_param_ty.as_ref().and_then(|ty| {
                if let Type::Reference(inner) = ty {
                    if ownership_mode == OwnershipMode::Borrowed
                        && self.inferred_borrowed_params.contains(&param.name)
                        && self.is_type_copy(formal_type)
                        && !crate::type_classification::is_copy_pass_by_value_formal(formal_type)
                    {
                        Some(format!("&{}", self.type_to_rust(inner)))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
        }
    }

    /// Whether a keep-owned contract holds against a borrow from the IR or from the callees.
    fn contract_facts(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        ownership_mode: OwnershipMode,
    ) -> ContractFacts {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            moves_via_struct_init,
            vec_store_borrow_ok,
            payload_forces_owned,
            cross_module_borrow_keep_owned,
            field_proj_readonly,
            borrow_delegation,
            ..
        } = facts;
        // Converged analyzer ownership is authoritative unless the body stores
        // the param in an owned payload (enum variant, constructor, struct field).
        // Do not overwrite facade / forward-ref / mixed-forwarder Owned contracts
        // with body-inferred Borrowed (regression-046 get/has_key Key formals).
        // Tuple-discard suppress-unused (`let _ = (key.bytes.len(), value)`)
        // must keep source ownership — analyzer Borrowed from field reads
        // must not overwrite (dogfood MemoryEngine::put / seed_write).
        // Exception: Vec readonly tuple discards still demote to `&Vec`
        // (`append_put` / `let _ = (key.len(), value.len())`).
        // Field-projection tuple-discards keep owned; bare-id discards
        // demote via early shared-borrow return (authz-reuse regression).
        let discard_keep_owned =
            self.param_only_used_in_discarding_let_binding(func.body.as_slice(), &param.name, func)
                && !self.param_only_used_as_bare_id_in_discarding_tuple(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !(Self::param_type_is_vec_container(&param.type_)
                    && self.param_has_readonly_expression_use(func.body.as_slice(), &param.name)
                    && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func));
        let keep_owned_facade = self
            .current_struct_name
            .as_ref()
            .is_some_and(|sn| self.struct_is_owned_engine_key_facade(sn, param))
            && !field_proj_readonly
            && !borrow_delegation;
        let to_owned_sibling =
            self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func);
        // Reuse outer `borrow_delegation` — do not re-enter
        // `param_should_emit_borrowed_delegation_formal` (stack overflow).
        // Prefer definitive IR borrows over body-walk keep-owned.
        // IR Owned still allows keep-owned / analyzer demotion until
        // the solver fully replaces those contracts.
        let ir_borrow = self
            .ir_param_ownership_definitive(&param.name)
            .filter(|m| matches!(m, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed));
        // Every resolved call site already expects `&T` (associated
        // `collides(grid: &VoxelGrid)`). That contract beats a stale
        // "stored" / forward-ref Owned guess on the caller formal.
        let shared_forward =
            self.param_call_sites_expect_borrow(func.body.as_slice(), &param.name, func)
                && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
                && (!self.param_has_use_outside_call_arguments(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) || self.param_non_call_uses_are_field_or_index_only(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ));
        let keep_owned_contract = if shared_forward {
            false
        } else if ir_borrow.is_some() && !discard_keep_owned && !cross_module_borrow_keep_owned {
            false
        } else {
            cross_module_borrow_keep_owned
                || payload_forces_owned
                || discard_keep_owned
                || keep_owned_facade
                || (self.current_fn_mixed_forwarder_params.contains(&param.name)
                    && !borrow_delegation)
                || (self.current_fn_forward_ref_if_params.contains(&param.name)
                    && !borrow_delegation)
                || (self.param_has_forward_ref_keep_owned(func.body.as_slice(), &param.name, func)
                    && !borrow_delegation)
                || (to_owned_sibling && !borrow_delegation)
                || (self.param_is_single_arg_call_only_delegate(param, func)
                    && self.param_passed_to_owned_non_copy_method_arg(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                    && !borrow_delegation
                    && !self.param_only_forwards_to_registry_borrow_callees(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )
                    && !self.param_passed_to_borrowing_callee(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ))
                || analyzed.field_extract_parameters.contains(&param.name)
                || (analyzed.returned_parameters.contains(&param.name)
                    && !self.associated_text_identity_return_may_borrow(func, param, analyzed))
                || (moves_via_struct_init && !vec_store_borrow_ok && !borrow_delegation)
        };
        // Mutated / MutBorrowed formals must not be forced Owned by facade
        // keep-owned heuristics (Copy aggregate field writes need `&mut T`).
        let keep_owned_contract = keep_owned_contract
            && !matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name));
        ContractFacts {
            discard_keep_owned,
            ir_borrow,
            shared_forward,
            keep_owned_contract,
        }
    }

    /// Settles the borrow, the keep-owned contract and the analyzer ownership, in that order.
    fn converged_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        contract: ContractFacts,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            vec_store_borrow_ok,
            payload_forces_owned,
            cross_module_borrow_keep_owned,
            field_proj_readonly,
            ..
        } = facts;
        let ContractFacts {
            discard_keep_owned,
            ir_borrow,
            shared_forward,
            keep_owned_contract,
        } = contract;
        // Prefer definitive IR borrows over body-walk keep-owned —
        // unless this is a payload-stored builder/setter without an
        // explicit IR `str_ref_params` hint (Banner::message: stale
        // IR Borrowed must not demote owned `string` field stores).
        let ir_str_ref_hint = self
            .current_ir_function
            .as_ref()
            .is_some_and(|ir| ir.str_ref_params.contains(&param.name));
        if shared_forward
            && !matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name))
        {
            ownership_mode = OwnershipMode::Borrowed;
            self.inferred_borrowed_params.insert(param.name.clone());
        } else if payload_forces_owned
            && !ir_str_ref_hint
            && !matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name))
        {
            ownership_mode = OwnershipMode::Owned;
            self.str_ref_optimized_params.remove(&param.name);
        } else if let Some(ir_mode) = ir_borrow {
            // E0053: trait formals already applied above — IR MutRef from
            // body mutation must not rewrite owned trait params to `&mut T`.
            if !discard_keep_owned && !self.in_trait_impl && !cross_module_borrow_keep_owned {
                ownership_mode = ir_mode;
            }
        } else if (self.param_passed_to_slice_search_string_elem(
            func.body.as_slice(),
            &param.name,
            func,
        ) || self.param_passed_to_string_ref_formal_callee(
            func.body.as_slice(),
            &param.name,
            func,
        )) && !matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name))
            && !keep_owned_contract
        {
            // Vec<String>::contains / binary_search need `&String` formals —
            // beat keep-owned facades that would leave owned `String`.
            ownership_mode = OwnershipMode::Borrowed;
            self.inferred_borrowed_params.insert(param.name.clone());
            self.str_ref_optimized_params.remove(&param.name);
        } else if keep_owned_contract {
            ownership_mode = OwnershipMode::Owned;
        } else if self.in_trait_impl {
            // E0053: trait ownership already applied above — do not
            // demote via field-proj / vec-store / inferred Borrowed.
        } else if !cross_module_borrow_keep_owned
            && !matches!(ownership_mode, OwnershipMode::MutBorrowed)
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name))
            && (field_proj_readonly
                || vec_store_borrow_ok
                || self.inferred_borrowed_params.contains(&param.name)
                || (self.param_call_sites_expect_borrow(func.body.as_slice(), &param.name, func)
                    && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
                    && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
                    && (self.param_only_used_as_call_argument(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ) || self.param_non_call_uses_are_field_or_index_only(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    ))))
        {
            // Promote-readonly / store-only Vec / field-proj beat analyzer Owned.
            // Never demote MutBorrowed / mutated formals (c.value = …, if-let mut).
            ownership_mode = OwnershipMode::Borrowed;
            if field_proj_readonly || vec_store_borrow_ok {
                self.inferred_borrowed_params.insert(param.name.clone());
            }
        } else if !cross_module_borrow_keep_owned {
            if let Some(analyzed_own) = analyzed.inferred_ownership.get(&param.name) {
                // Never demote IR/registry MutBorrowed to analyzer Owned —
                // the analyzer may not see cross-file passthrough mutations.
                if !(*analyzed_own == OwnershipMode::Owned
                    && ownership_mode == OwnershipMode::MutBorrowed)
                {
                    ownership_mode = *analyzed_own;
                }
            } else if self.get_param_ownership(&param.name, analyzed) == Some(OwnershipMode::Owned)
            {
                // Same guard: don't demote MutBorrowed to Owned.
                if ownership_mode != OwnershipMode::MutBorrowed {
                    ownership_mode = OwnershipMode::Owned;
                }
            }
        }
        ownership_mode
    }

    /// Mutated formals beat owned heuristics; field method calls that only read do not count as mutation.
    fn mutated_ownership_mode(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        contract: ContractFacts,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            payload_stored,
            payload_forces_owned,
            cross_module_borrow_keep_owned,
            trait_impl_owned_string,
            ..
        } = facts;
        let ContractFacts {
            keep_owned_contract,
            ..
        } = contract;
        // MutBorrowed / mutated formals beat false-positive Owned heuristics
        // (payload / if-branch / facade). Shared Borrowed must NOT overwrite
        // keep-owned contracts (dogfood Key discards, forward-ref facades) — those
        // stay Owned even when the analyzer marks field reads as Borrowed.
        // Trait impls: E0053 — trait ownership wins (never flip owned → &/&mut).
        // Payload stores (enum variant / struct field): keep Owned.
        // Copy aggregates: field method calls are not `&mut` mutations.
        if !self.in_trait_impl
            && !trait_impl_owned_string
            && !cross_module_borrow_keep_owned
            && !param.pins_string_ref()
            && !analyzed.returned_parameters.contains(&param.name)
            && !payload_forces_owned
            && !payload_stored
        {
            let analyzed_mode = analyzed
                .inferred_ownership
                .get(&param.name)
                .copied()
                .or_else(|| self.param_ownership_for_formal_demotion(&param.name, analyzed));
            let copy_aggregate = self.is_type_copy(&param.type_);
            // Without local field/index writes: field-method calls alone
            // are not `&mut` mutations (Copy AppDeps *and* non-Copy
            // `Writer { tag: string }` — post_journal_entry). Passthrough
            // args (`shift_right(p)`) must keep analyzer MutBorrowed —
            // `param_passed_as_call_argument` distinguishes that.
            // Prefer IR when the solver already decided ownership.
            let false_mut_on_field_methods =
                self.param_false_mut_from_readonly_field_methods(param, func, analyzed, false);
            if false_mut_on_field_methods && matches!(ownership_mode, OwnershipMode::MutBorrowed) {
                ownership_mode = OwnershipMode::Owned;
            } else if false_mut_on_field_methods
                && matches!(ownership_mode, OwnershipMode::Borrowed)
                && !self.inferred_borrowed_params.contains(&param.name)
                && !self.param_only_used_via_field_or_index_projection(
                    func.body.as_slice(),
                    &param.name,
                )
            {
                ownership_mode = OwnershipMode::Owned;
            } else if !false_mut_on_field_methods
                && (matches!(analyzed_mode, Some(OwnershipMode::MutBorrowed))
                    || (analyzed.mutated_parameters.contains(&param.name)
                        && !analyzed.returned_parameters.contains(&param.name)))
            {
                ownership_mode = OwnershipMode::MutBorrowed;
            } else if matches!(analyzed_mode, Some(OwnershipMode::Borrowed))
                && !keep_owned_contract
                && !copy_aggregate
            {
                ownership_mode = OwnershipMode::Borrowed;
            }
        }
        ownership_mode
    }

    /// Text the body only reads, formats or discards is `&str`; runtime `AsRef` callees keep it owned.
    fn text_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            payload_stored,
            trait_impl_owned_string,
            ..
        } = facts;
        // Readonly unused WJ `string` formals historically demoted to `&str`
        // for forward-ref call sites (DialogCondition → Inventory::has_item).
        // Free functions included (wal `replay_all(path)`).
        // Discard-only `let _ = path` / `let _ = (path, …)` also demote — analyzer
        // often keeps Owned for the move-into-discard, which must not win here.
        // Pure unused + analyzer Owned stay Owned: sibling APIs that
        // return/consume the same `string` formal must share call-site
        // `.to_string()` (claim_next vs heartbeat_tick).
        // Runtime AsRef modules: keep owned `String` + `&` at the call
        // site only when callees do not already expect a borrow.
        let asref_fwd =
            self.param_asref_runtime_forces_owned_formal(func.body.as_slice(), &param.name, func);
        // Do not demote pub owned `string` module APIs (P3.264
        // concat2/overlay_row): call sites must pass owned String.
        let format_only_string = crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && self.param_used_as_read_operand(func.body.as_slice(), &param.name)
            && !self.param_passed_as_call_argument(func.body.as_slice(), &param.name, func)
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func);
        let str_ref_ok = (self.str_ref_optimized_params.contains(&param.name)
            || self.str_ref_optimizable_param(analyzed, &param.name)
            || format_only_string
            || self.param_only_forwards_to_borrowed_text_callees(
                func.body.as_slice(),
                &param.name,
                func,
            ))
            && !self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !asref_fwd;
        if format_only_string {
            self.str_ref_optimized_params.insert(param.name.clone());
        }
        if asref_fwd {
            // Keep owned `String` + call-site `&` for db/env/… AsRef APIs.
            self.str_ref_optimized_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
            ownership_mode = OwnershipMode::Owned;
        }
        if !self.in_trait_impl
            && !trait_impl_owned_string
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !analyzed.returned_parameters.contains(&param.name)
            && !param.pins_string_ref()
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && (self.param_only_used_in_simple_or_tuple_discard(func.body.as_slice(), &param.name)
                || str_ref_ok)
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !payload_stored
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name)
        {
            ownership_mode = OwnershipMode::Borrowed;
            self.str_ref_optimized_params.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
        }
        ownership_mode
    }

    /// Last word of the callee signatures: map keys, mutable passthrough, owned forwards, `Copy` scalars
    /// and `?` forwards.
    fn signature_restored_ownership_mode(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
        registry: RegistryFacts,
        contract: ContractFacts,
        mut ownership_mode: OwnershipMode,
    ) -> OwnershipMode {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            cross_module_borrow_keep_owned,
            ..
        } = facts;
        let RegistryFacts {
            registry_ownership, ..
        } = registry;
        let ContractFacts { shared_forward, .. } = contract;
        // Terminal signature-driven restores — beat engine stubs /
        // keep-owned heuristics that would leave map keys Owned or
        // Copy passthrough formals as owned `mut T`.
        if param.name != "self"
            && !self.is_type_copy(&param.type_)
            && self.param_only_forwarded_to_collection_key_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            ownership_mode = OwnershipMode::Borrowed;
            self.inferred_borrowed_params.insert(param.name.clone());
        }
        // E0053: trait-impl formals already match the trait item above.
        // Stale registry MutBorrowed (self-slot index bleed, empty-body
        // stubs) must not rewrite owned Copy/non-self trait params to
        // `&mut T` (`set_camera(camera: CameraData)`).
        // Custom aggregates demoted by readonly field-method false-mut
        // (reverse_entry / post_journal_entry) must not be re-mutated
        // solely from registry MutBorrowed.
        let false_mut_on_field_methods =
            self.param_false_mut_from_readonly_field_methods(param, func, analyzed, true);
        // Forward-only owned callees (`create` → owned `post_journal_entry`)
        // must not be re-promoted to `&mut` from stale registry MutBorrowed.
        // Never treat mut-borrowing callees (take/restore) as owned forwards.
        let forwards_to_owned =
            !self.param_passed_to_mut_borrowing_callee(func.body.as_slice(), &param.name, func)
                && (self.param_only_forwards_to_emitted_owned_callees(
                    func.body.as_slice(),
                    &param.name,
                    func,
                ) || (matches!(&param.type_, Type::Custom(_))
                    && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    && !self.is_type_copy(&param.type_)
                    && self.param_passes_to_wj_owned_sibling_call(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    )));
        if param.name != "self"
            && !self.in_trait_impl
            && !forwards_to_owned
            && (self.param_passed_to_mut_borrowing_callee(func.body.as_slice(), &param.name, func)
                || (matches!(registry_ownership, Some(OwnershipMode::MutBorrowed))
                    && !false_mut_on_field_methods))
        {
            ownership_mode = OwnershipMode::MutBorrowed;
            self.inferred_mut_borrowed_params.insert(param.name.clone());
        }
        if forwards_to_owned
            && !shared_forward
            && matches!(
                ownership_mode,
                OwnershipMode::MutBorrowed | OwnershipMode::Borrowed
            )
            && matches!(&param.type_, Type::Custom(_))
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
        }

        // Copy pass-by-value scalars (`bool`/`int`/`float`): read-only
        // formals stay owned. IR/registry can spuriously assign MutBorrowed
        // for params used only in `if cond` (method if-else assignment).
        if param.name != "self"
            && crate::type_classification::is_copy_pass_by_value_formal(&param.type_)
            && !analyzed.mutated_parameters.contains(&param.name)
            && !analyzed.field_mutated_parameters.contains(&param.name)
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.inferred_borrowed_params.remove(&param.name);
        }

        if cross_module_borrow_keep_owned && !shared_forward {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
        }
        if param.name != "self"
            && !shared_forward
            && self.param_passed_via_tryop_to_borrowing_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
        {
            ownership_mode = OwnershipMode::Owned;
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
        }
        ownership_mode
    }
}
