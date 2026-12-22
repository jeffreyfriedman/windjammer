//! The formal type for each source ownership hint: owned, `&`, `&mut` or inferred.

use super::{FormalFacts, FormalSite, Step};
use crate::analyzer::OwnershipMode;
use crate::codegen::rust::CodeGenerator;
use crate::parser::Type;
use std::ops::ControlFlow::{Break, Continue};

impl<'ast> CodeGenerator<'ast> {
    /// `OwnershipHint::Inferred`: the ownership the compiler decides, printed as a type.
    pub(super) fn inferred_hint_type(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> Step<String> {
        let FormalSite {
            param, analyzed, ..
        } = site;
        let FormalFacts { formal_type, .. } = facts;
        self.inferred_hint_borrowed_formal(site, facts)?;
        let (force_owned_collection_key, discard_only) =
            self.discarded_param_formal(site, facts)?;
        let analyzer_owned_value_param =
            matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::Owned)
            ) && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_));
        Continue(
            if matches!(formal_type, Type::Reference(_) | Type::MutableReference(_))
                && !force_owned_collection_key
                && !discard_only
                && !analyzer_owned_value_param
            {
                self.reference_type(site, facts)
            } else if force_owned_collection_key {
                self.type_to_rust(&param.type_)
            } else {
                self.solved_mode_type(site, facts)?
            },
        )
    }

    /// `OwnershipHint::Owned`: a mutable binding, unless the analyzer saw a mutation or a borrow the caller
    /// must see.
    pub(super) fn owned_hint_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> String {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            payload_forces_owned,
            cross_module_borrow_keep_owned,
            asref_runtime_keep_owned,
            formal_type,
            ..
        } = facts;
        // Check if the analyzer inferred MutBorrowed (e.g., Copy type
        // mutated through method call — caller wants mutation visible).
        // Skip in trait impls: trait signature must match exactly.
        if !self.in_trait_impl {
            let vec_push_keeps_owned =
                self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
                    || self.param_only_forwards_to_emitted_owned_callees(
                        func.body.as_slice(),
                        &param.name,
                        func,
                    );
            if !param.is_mutable {
                if let Some(OwnershipMode::MutBorrowed) =
                    self.get_param_ownership(&param.name, analyzed)
                {
                    if !vec_push_keeps_owned {
                        self.inferred_mut_borrowed_params.insert(param.name.clone());
                        return format!("&mut {}", self.type_to_rust(formal_type));
                    }
                }
            }
            if !analyzed.returned_parameters.contains(&param.name)
                && !param.is_mutable // `mut p: P` is the callee's own copy (SPEC-OWN-008)
                && analyzed.mutated_parameters.contains(&param.name)
                && !self.is_type_copy(formal_type)
                && !vec_push_keeps_owned
            {
                self.inferred_mut_borrowed_params.insert(param.name.clone());
                return format!("&mut {}", self.type_to_rust(formal_type));
            }
        }
        if param.name != "self"
            && !asref_runtime_keep_owned
            && !cross_module_borrow_keep_owned
            && !payload_forces_owned
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_single_arg_owned_self_or_field_forward(param, func)
            && self.param_should_emit_borrowed_delegation_formal(param, func)
            && !self.is_collection_key_owned_param(param, func)
            && !self.param_has_owning_method_use(func.body.as_slice(), &param.name, func)
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            if type_str == "&str" || type_str.starts_with("&'a str") || type_str.ends_with(" str") {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
            return format!("{}: {}", param.name, type_str);
        }
        let str_ref_formal_ok = (self.str_ref_optimized_params.contains(&param.name)
            || self.str_ref_optimizable_param(analyzed, &param.name))
            && !self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !asref_runtime_keep_owned
            && !payload_forces_owned
            && !self.in_trait_impl
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && (!self.function_return_is_text(func)
                || self.str_ref_optimizable_param(analyzed, &param.name))
            && !param.pins_string_ref()
            && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            && !self.is_collection_key_owned_param(param, func)
            && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name);
        if str_ref_formal_ok {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            self.str_ref_optimized_params.insert(param.name.clone());
            return format!("{}: {}", param.name, type_str);
        }
        // Owned parameters are always mutable in Windjammer
        format!("mut {}: {}", param.name, self.type_to_rust(formal_type))
    }

    /// `OwnershipHint::Ref`: `&T`, except for `Copy` types and public text formals.
    pub(super) fn ref_hint_type(
        &self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> Step<String> {
        let FormalSite {
            param,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts { formal_type, .. } = facts;
        // Public API keeps owned `string` despite Ref / analyzer demotion.
        if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            && self.pub_module_api_keeps_owned_string_formal(func, param)
        {
            return Break(self.type_to_rust(&param.type_));
        }
        // Don't add & if the type is already a Reference
        Continue(
            if matches!(formal_type, Type::Reference(_) | Type::MutableReference(_)) {
                if self.is_type_copy(&param.type_)
                    && !self.inferred_borrowed_params.contains(&param.name)
                    && (!self.ir_cutover.ownership
                        || !matches!(
                            self.get_param_ownership(&param.name, analyzed),
                            Some(OwnershipMode::Borrowed)
                        ))
                {
                    self.type_to_rust(&param.type_)
                } else {
                    self.type_to_rust(formal_type)
                }
            } else {
                // TDD FIX: Copy types pass by value even with Ref hint
                if self.is_type_copy(formal_type) {
                    self.type_to_rust(formal_type)
                } else if crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                    && self.pub_module_api_keeps_owned_string_formal(func, param)
                {
                    self.type_to_rust(&param.type_)
                } else {
                    // TDD FIX: Borrowed → &T (including &String for strings)
                    // Correctness > idioms: &String works with Vec<String> methods
                    format!("&{}", self.type_to_rust(formal_type))
                }
            },
        )
    }

    /// `OwnershipHint::Inferred`: `&str` for optimizable text, `&T` for delegation and call-only
    /// forwarders.
    fn inferred_hint_borrowed_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> Step {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            payload_forces_owned,
            cross_module_borrow_keep_owned,
            asref_runtime_keep_owned,
            trait_impl_owned_string,
            ..
        } = facts;
        if param.name != "self" {
            let str_ref_formal_ok = (self.str_ref_optimized_params.contains(&param.name)
                || self.str_ref_optimizable_param(analyzed, &param.name))
                && !self.param_explicit_clone_forwards_to_undemoted_owned_wj_callee(
                    func.body.as_slice(),
                    &param.name,
                    func,
                )
                && !asref_runtime_keep_owned
                && !payload_forces_owned
                && !self.in_trait_impl
                && !self.pub_module_api_keeps_owned_string_formal(func, param)
                && (!self.function_return_is_text(func)
                    || self.str_ref_optimizable_param(analyzed, &param.name))
                && !param.pins_string_ref()
                && crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
                && !matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
                && !self.is_collection_key_owned_param(param, func)
                && !self.param_stored_in_owned_payload(func.body.as_slice(), &param.name);
            if str_ref_formal_ok {
                let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
                self.emitted_rust_ref_formals.insert(param.name.clone());
                self.inferred_borrowed_params.insert(param.name.clone());
                self.inferred_mut_borrowed_params.remove(&param.name);
                self.str_ref_optimized_params.insert(param.name.clone());
                return Break(format!("{}: {}", param.name, type_str));
            }
        }

        // Pure delegation / call-only forwarders: emit &T even when IR/analyzer
        // left the converged formal as owned (dogfood LsmEngine::get → MemoryEngine::get).
        // Never demote mutated / MutBorrowed params to shared `&T`.
        // Tuple discards (`let _ = (key.bytes.len(), value)`) keep source ownership.
        // Trait-impl owned `string` and `@string_ref` must keep their contracts.
        if !trait_impl_owned_string
            && !asref_runtime_keep_owned
            && !cross_module_borrow_keep_owned
            && !payload_forces_owned
            && !self.pub_module_api_keeps_owned_string_formal(func, param)
            && !param.pins_string_ref()
            && !self.param_must_not_demote_to_shared_borrow(&param.name, analyzed, None)
            && !analyzed.returned_parameters.contains(&param.name)
            && !analyzed.field_extract_parameters.contains(&param.name)
            && !self.param_single_arg_owned_self_or_field_forward(param, func)
            && self.param_should_emit_borrowed_delegation_formal(param, func)
            && !self.param_only_used_in_discarding_let_binding(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.is_collection_key_owned_param(param, func)
            // Multi-stmt allowed: `param_should_emit_borrowed_delegation_formal`
            // already gates multiparam store forwards (`apply_patch_put`),
            // including when the body stores via owned callees (regression-047).
            && !self.func_is_pure_forwarding_delegate(func)
            // Copy scalars stay pass-by-value (auto_ref_deref_copy / Vec::contains
            // auto-borrows at the call site).
            && !crate::type_classification::is_copy_pass_by_value_formal(
                &param.type_,
            )
        {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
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

    /// A parameter the body only discards. Goes on with whether it is an owned collection key and whether
    /// it is discarded.
    fn discarded_param_formal(
        &mut self,
        site: FormalSite<'_, 'ast>,
        facts: FormalFacts<'_>,
    ) -> Step<(bool, bool)> {
        let FormalSite {
            param,
            param_idx,
            func,
            analyzed,
            ..
        } = site;
        let FormalFacts {
            payload_forces_owned,
            ..
        } = facts;
        // Check if type already has ownership baked in (like &str from string inference)
        let force_owned_collection_key = self.is_collection_key_owned_param(param, func);
        let discard_only =
            self.param_only_used_in_discarding_let_binding(func.body.as_slice(), &param.name, func);
        // Bare tuple-discard (`let _ = (a, b)`) → shared `&T` so callers
        // reuse without `.clone()` (authz-reuse regression). Field-projection discards
        // and owned-Key engine facades (key.bytes lookups) keep owned formals.
        // Do not use `struct_is_owned_engine_key_facade` here — its early
        // fallback falsely matches any 2-method impl with a Custom param
        // (TupleStore::has_tuple).
        let discard_as_shared_borrow = self
            .param_only_used_as_bare_id_in_discarding_tuple(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !analyzed.field_extract_parameters.contains(&param.name)
            && !payload_forces_owned
            && !force_owned_collection_key
            && !self.current_struct_name.as_ref().is_some_and(|sn| {
                self.struct_has_owned_key_field_lookup.contains(sn)
            })
            // Bare discard intentionally demotes Owned formals — do not
            // consult `param_must_not_demote_to_shared_borrow` (Owned hint).
            && !matches!(
                self.get_param_ownership(&param.name, analyzed),
                Some(OwnershipMode::MutBorrowed)
            )
            && !(analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name))
            && !matches!(
                &param.type_,
                Type::Reference(_) | Type::MutableReference(_)
            );
        if discard_as_shared_borrow {
            let type_str = self.borrowed_formal_rust_type_for_param(param, func, param_idx);
            self.emitted_rust_ref_formals.insert(param.name.clone());
            self.inferred_borrowed_params.insert(param.name.clone());
            self.inferred_mut_borrowed_params.remove(&param.name);
            if type_str == "&str" || type_str.starts_with("&'a str") || type_str.ends_with(" str") {
                self.str_ref_optimized_params.insert(param.name.clone());
            }
            return Break(format!("{}: {}", param.name, type_str));
        }
        Continue((force_owned_collection_key, discard_only))
    }

    /// A formal type that already carries its `&` or `&mut`; `Copy` aggregates drop a borrow nothing needs.
    fn reference_type(&self, site: FormalSite<'_, 'ast>, facts: FormalFacts<'_>) -> String {
        let FormalSite {
            param, analyzed, ..
        } = site;
        let FormalFacts { formal_type, .. } = facts;
        // Copy aggregates: strip spurious shared `&T` from readonly field
        // reads. Keep `&mut T` when the body mutates (MutBorrowed / mutated).
        let mut_copy_formal = matches!(formal_type, Type::MutableReference(_))
            || matches!(
                analyzed.inferred_ownership.get(&param.name),
                Some(OwnershipMode::MutBorrowed)
            )
            || matches!(
                self.get_param_ownership(&param.name, analyzed),
                Some(OwnershipMode::MutBorrowed)
            )
            || (analyzed.mutated_parameters.contains(&param.name)
                && !analyzed.returned_parameters.contains(&param.name));
        if self.is_type_copy(&param.type_)
            && !mut_copy_formal
            && !self.inferred_borrowed_params.contains(&param.name)
            && !self.inferred_mut_borrowed_params.contains(&param.name)
            && (!self.ir_cutover.ownership
                || !matches!(
                    self.get_param_ownership(&param.name, analyzed),
                    Some(OwnershipMode::Borrowed)
                ))
        {
            self.type_to_rust(&param.type_)
        } else {
            // Already has & or &mut - just convert
            self.type_to_rust(formal_type)
        }
    }
}
