//! Peel stale or spurious borrows: multi-candidate owned formals, confirmed shared refs, copy aggregates, match-arm text.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Multi-candidate owned-formal peel: any defining-module / global / local
    /// signature that confirms owned emission wins over stale Borrowed stubs.
    /// Signature-driven only — no method-name ownership heuristics.
    fn peel_owned_borrow_to_move_or_clone(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
    ) {
        let base =
            crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.local_binding_reused_after_current_statement(name)
                && !self.binding_is_copy_pass_by_value_scalar(name)
                && !base.ends_with(".clone()")
            {
                *coerced = format!("{base}.clone()");
                return;
            }
        }
        *coerced = base;
    }


    pub(crate) fn peel_stale_borrow_for_multi_candidate_owned_formal(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        arg_index: usize,
        primary_sig: &crate::analyzer::FunctionSignature,
        registry: &SignatureRegistry,
        wants_mut: bool,
    ) {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let receiver_base = callee_name.rsplit_once("::").map(|(ty, _)| {
            ty.rsplit("::")
                .next()
                .unwrap_or(ty)
                .split('<')
                .next()
                .unwrap_or(ty)
        });
        let type_qualified = callee_name.contains("::");
        let refreshed =
            self.refreshed_call_site_sig_for_arg(registry, callee_name, arg_index, primary_sig);
        // Type-qualified map/set lookups (`HashMap::get`) must not consult bare method
        // homonyms (`NoteStore::get`) when deciding owned vs shared-ref peel.
        if type_qualified {
            if let Some(base) = receiver_base {
                if (crate::type_classification::is_map_type_name(base)
                    || crate::type_classification::is_set_type_name(base))
                    && (self.is_collection_key_lookup_at_site(&refreshed, arg_index, Some(base))
                        || self.is_collection_key_lookup_at_site(
                            primary_sig,
                            arg_index,
                            Some(base),
                        ))
                {
                    return;
                }
            }
        }
        let homonym_candidate = if type_qualified {
            None
        } else {
            registry.find_unique_signature_ending_with(simple)
        };
        let global_homonym = if type_qualified {
            None
        } else {
            self.global_signature_registry
                .as_ref()
                .and_then(|g| g.find_unique_signature_ending_with(simple))
        };
        let method_resolved = callee_name.rsplit_once("::").and_then(|(rt, method)| {
            self.resolve_method_function_signature(rt, method, arg_index + 1)
        });
        let candidates: [Option<&crate::analyzer::FunctionSignature>; 9] = [
            registry.get_signature(callee_name),
            if type_qualified {
                None
            } else {
                registry.get_signature(simple)
            },
            homonym_candidate,
            self.global_signature_registry
                .as_ref()
                .and_then(|g| g.get_signature(callee_name)),
            if type_qualified {
                None
            } else {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(simple))
            },
            global_homonym,
            method_resolved.as_ref(),
            Some(primary_sig),
            Some(&refreshed),
        ];
        if self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
            && (coerced.starts_with('&') || coerced.starts_with("&mut "))
            && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
        {
            self.peel_owned_borrow_to_move_or_clone(coerced, arg_expr);
            return;
        }
        let mut_arg_emitted = self
            .function_emitted_mut_arg_indices
            .get(callee_name)
            .or_else(|| self.function_emitted_mut_arg_indices.get(simple))
            .is_some_and(|indices| indices.contains(&arg_index));
        let any_emitted_owned = candidates
            .iter()
            .flatten()
            .any(|sig| Self::sig_arg_confirms_owned_emission(sig, arg_index));
        let any_emits_shared = candidates.iter().flatten().any(|sig| {
            let pidx = sig.arg_param_index(arg_index);
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
        });
        let any_expects_owned = candidates.iter().flatten().any(|sig| {
            let pidx = sig.arg_param_index(arg_index);
            crate::ir::signature_bridge::call_site_expects_owned_pass(sig, pidx)
        });
        let any_expects_mut = wants_mut
            || mut_arg_emitted
            || candidates.iter().flatten().any(|sig| {
                let pidx = sig.arg_param_index(arg_index);
                matches!(
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                        sig, arg_index,
                    ),
                    crate::analyzer::OwnershipMode::MutBorrowed,
                ) || sig.param_types.get(pidx).is_some_and(|t| {
                    matches!(t, Type::MutableReference(_))
                }) || sig.formal_param_type(pidx).is_some_and(|t| {
                    matches!(t, Type::MutableReference(_))
                })
            });
        let peel_owned = (any_emitted_owned || (!any_emits_shared && any_expects_owned))
            && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                registry,
                callee_name,
                Some(primary_sig),
                arg_index,
            );
        // Prefer refreshed / primary for shared-ref confirmation — owned emission among
        // other layered stubs must not peel a confirmed `&str` / `&T` formal.
        // Any candidate with codegen-owned emission beats stale shared-ref stubs
        // (`MemoryEngine::put(key)` not `&key.clone()`).
        let confirmed_shared_ref = !any_emitted_owned && {
            let rpidx = refreshed.arg_param_index(arg_index);
            let ppidx = primary_sig.arg_param_index(arg_index);
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&refreshed, rpidx)
                || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    primary_sig,
                    ppidx,
                )
        };
        // Owned emission wins over stale Borrowed/MutBorrowed stubs (HTTP `to_response(reply)`).
        // Only keep `&mut` when *this* codegen recorded a mut formal slot — not when a
        // layered analysis candidate still says MutBorrowed after field-forward restore.
        if peel_owned && !confirmed_shared_ref {
            if coerced.starts_with("&mut ")
                && (any_emitted_owned || any_expects_owned)
                && !mut_arg_emitted
            {
                self.peel_owned_borrow_to_move_or_clone(coerced, arg_expr);
            } else if !any_expects_mut
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && (any_emitted_owned || any_expects_owned)
            {
                self.peel_owned_borrow_to_move_or_clone(coerced, arg_expr);
            }
        }
    }


    /// Prefer-shared enforce that preserves IR-confirmed `&` (bug_e0308).
    ///
    /// Stale analyzer stubs must not strip collision-aware shared borrows when
    /// any registry view emits shared-ref for the slot.
    pub(crate) fn enforce_ir_ownership_preserving_confirmed_shared_ref(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        arg_index: usize,
        sig: &crate::analyzer::FunctionSignature,
        registry: &SignatureRegistry,
    ) {
        // Import aliases: never let bare homonym metadata (`query_get`) override `dep::fn`.
        if self.import_fn_alias_map.contains_key(callee_name) {
            let lookup = self.signature_lookup_callee_name(callee_name);
            let enforce_sig = self
                .global_signature_registry
                .as_ref()
                .and_then(|g| g.get_signature(lookup.as_ref()).cloned())
                .unwrap_or_else(|| sig.clone());
            let pidx = enforce_sig.arg_param_index(arg_index);
            self.enforce_call_site_ownership_contract(
                coerced,
                arg_expr,
                &enforce_sig,
                pidx,
                callee_name,
                arg_index,
            );
            return;
        }
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let pidx = sig.arg_param_index(arg_index);
        let skip_bare_homonym =
            crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            );
        let key_receiver = crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
            callee_name,
            None,
            sig,
        );
        let is_collection_key =
            self.is_collection_key_lookup_at_site(sig, arg_index, key_receiver.as_deref());
        // Existing `&T` / `&mut T` bindings coerce to shared `&T` — never keep stacked `&`
        // (`run_dense(&csr)` when `csr: &mut DenseCsr` and callee emits `&DenseCsr`).
        if matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.identifier_binding_already_rust_ref(name)
        ) {
            let enforce_sig =
                crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature({
                    let mut candidates = vec![
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(callee_name).cloned()),
                        Some(sig.clone()),
                        registry.get_signature(callee_name).cloned(),
                    ];
                    if !skip_bare_homonym {
                        candidates.insert(
                            1,
                            self.global_signature_registry
                                .as_ref()
                                .and_then(|g| g.get_signature(simple).cloned()),
                        );
                        candidates.push(registry.get_signature(simple).cloned());
                    }
                    candidates
                })
                .unwrap_or_else(|| sig.clone());
            let epidx = enforce_sig.arg_param_index(arg_index);
            if crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&enforce_sig, epidx)
            {
                *coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                    .to_string();
                return;
            }
        }
        let mut enforce_sig =
            crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature({
                let mut candidates = vec![
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(callee_name).cloned()),
                    Some(sig.clone()),
                    registry.get_signature(callee_name).cloned(),
                ];
                if !skip_bare_homonym {
                    candidates.insert(
                        1,
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(simple).cloned()),
                    );
                    candidates.push(registry.get_signature(simple).cloned());
                }
                candidates
            })
            .unwrap_or_else(|| sig.clone());
        enforce_sig = crate::codegen::rust::signature_promotion::prefer_shared_text_ref_signature(
            Some(enforce_sig),
            self.global_signature_registry
                .as_ref()
                .and_then(|g| g.get_signature(callee_name))
                .or_else(|| {
                    if skip_bare_homonym {
                        None
                    } else {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(simple))
                    }
                }),
            pidx,
        )
        .unwrap_or_else(|| sig.clone());
        let pidx = enforce_sig.arg_param_index(arg_index);
        let global_confirms_shared = self.global_signature_registry.as_ref().is_some_and(|g| {
            let keys: Vec<&str> = if skip_bare_homonym {
                vec![callee_name]
            } else {
                vec![callee_name, simple]
            };
            keys.into_iter().any(|key| {
                g.lookup_method(key).is_some_and(|gs| {
                    let gp = gs.arg_param_index(arg_index);
                    crate::ir::emission_contract::callee_emits_shared_rust_ref_param(gs, gp)
                })
            })
        });
        let formal_is_closure = enforce_sig
            .formal_param_type(pidx)
            .or_else(|| enforce_sig.param_types.get(pidx))
            .is_some_and(crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait);
        let keep_shared_ref = !matches!(arg_expr, Expression::Closure { .. })
            && !formal_is_closure
            && coerced.starts_with('&')
            && (is_collection_key
                || global_confirms_shared
                || (!crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &enforce_sig,
                    pidx,
                ) && !crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(
                    &enforce_sig,
                    pidx,
                )
                    && !crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                        &enforce_sig,
                        pidx,
                    )
                    && crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                        &enforce_sig,
                        pidx,
                    )));
        if !keep_shared_ref {
            self.enforce_call_site_ownership_contract(
                coerced,
                arg_expr,
                &enforce_sig,
                pidx,
                callee_name,
                arg_index,
            );
        }
    }


    /// Peel `&mut` when the formal is an owned Copy aggregate (not a true `&mut T` slot).
    pub(super) fn peel_spurious_mut_borrow_on_owned_copy_aggregate(
        &self,
        coerced: &mut String,
        callee_name: &str,
        arg_index: usize,
        sig: &crate::analyzer::FunctionSignature,
    ) {
        if !coerced.starts_with("&mut ") {
            return;
        }
        let idx = sig.arg_param_index(arg_index);
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let mut_arg_emitted = self
            .function_emitted_mut_arg_indices
            .get(callee_name)
            .or_else(|| self.function_emitted_mut_arg_indices.get(simple))
            .is_some_and(|indices| indices.contains(&arg_index));
        if mut_arg_emitted {
            return;
        }
        let Some(formal) = sig.formal_param_type(idx) else {
            return;
        };
        let bare = match formal {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        if crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
            && !crate::type_classification::is_copy_pass_by_value_formal(bare)
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !matches!(sig.param_types.get(idx), Some(Type::MutableReference(_)))
            && !matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                    sig, idx,
                ),
                crate::analyzer::OwnershipMode::MutBorrowed,
            )
        {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }
    }


    /// Match-arm bindings into shared-ref text / `&str` formals keep a shared borrow
    /// (no `.clone()`, no owned pass). Owned `string` formals must move — do not
    /// treat bare `Type::String` as readonly (multipass match-Ok → owned helper).
    pub(super) fn ensure_shared_borrow_on_match_arm_readonly_text(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) {
        let Expression::Identifier { name, .. } = arg_expr else {
            return;
        };
        if !self.match_arm_bindings.contains(name.as_str()) {
            return;
        }
        let pidx = sig.arg_param_index(arg_index);
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return;
        }
        let wants_shared = crate::ir::signature_bridge::call_site_wants_shared_text_ref(sig, pidx)
            || sig
                .param_types
                .get(pidx)
                .is_some_and(|t| matches!(t, Type::Reference(_)));
        if !wants_shared {
            return;
        }
        if coerced.ends_with(".clone()") {
            crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
        }
        if !coerced.starts_with('&') {
            *coerced = format!("&{coerced}");
        }
    }
}
