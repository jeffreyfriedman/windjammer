//! Post-IR reconciliation of `&mut` borrows and owned peels, and Fn-trait or closure call arguments.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::ir::safety_type::{OwnedType, Region};
use crate::parser::{Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Post-IR reconcile: apply mut-borrow and peel stale `&`/`&mut` for owned formals.
    ///
    /// Single source of truth for the clusters previously duplicated in
    /// `regular_call_arguments` / method `arguments` after `apply_ir_call_site_coercion`.
    /// Signature-driven only — no method-name ownership heuristics.
    pub(crate) fn reconcile_post_ir_mut_borrow_and_owned_peel(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        arg_index: usize,
        sig: &crate::analyzer::FunctionSignature,
        registry: &SignatureRegistry,
        receiver_type_name: Option<&str>,
        receiver: Option<&Expression<'ast>>,
        user_arg_count: Option<usize>,
        has_ownership_collision: bool,
    ) {
        // Prefer defining-module codegen refresh (`emitted_rust_ref_params`) over stale
        // importer/collision stubs before any owned-formal peel (map getters).
        let mut sig = self.refreshed_call_site_sig_for_arg(registry, callee_name, arg_index, sig);
        // Exact runtime-std owned contract (`json::to_string(value: T)`) beats a
        // MutBorrowed `to_string` homonym left on `contract_sig` after IR.
        if let Some(std_sig) = SignatureRegistry::stdlib().get_signature(callee_name) {
            let pidx = std_sig.arg_param_index(arg_index);
            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(std_sig, pidx)
            {
                sig = std_sig.clone();
            }
        }
        // Import aliases: never let bare homonym metadata override the qualified dep fn.
        if self.import_fn_alias_map.contains_key(callee_name) {
            if let Some(global) = self.global_signature_registry.as_ref() {
                let lookup = self.signature_lookup_callee_name(callee_name);
                if let Some(dep) = global.get_signature(lookup.as_ref()) {
                    sig = dep.clone();
                }
            }
        }
        let param_idx = sig.arg_param_index(arg_index);
        let local_move_owned_text = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.local_should_move_into_owned_text_formal(name, &sig, arg_index)
        );
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let is_collection_key_site = {
            let key_receiver =
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    &sig,
                );
            self.is_collection_key_lookup_at_site(&sig, arg_index, key_receiver.as_deref())
        };
        let skip_bare_homonym =
            crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            );
        let lookup_callee = self.signature_lookup_callee_name(callee_name);
        let lookup_ref = lookup_callee.as_ref();
        let import_alias_resolved = self.import_fn_alias_map.contains_key(callee_name);
        let global_confirms_shared_ref = |pidx: usize| {
            self.global_signature_registry.as_ref().is_some_and(|g| {
                let keys: Vec<&str> = if import_alias_resolved {
                    vec![lookup_ref]
                } else if skip_bare_homonym {
                    vec![callee_name, lookup_ref]
                } else {
                    vec![callee_name, lookup_ref, simple]
                };
                keys.into_iter()
                    .flat_map(|key| {
                        let mut out = vec![g.get_signature(key), g.lookup_method(key)];
                        if !skip_bare_homonym && !import_alias_resolved {
                            out.push(g.find_unique_signature_ending_with(simple));
                        }
                        out
                    })
                    .flatten()
                    .any(|gs| {
                        !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            gs, pidx,
                        ) && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            gs, pidx,
                        )
                    })
            })
        };
        let global_or_local_confirms_owned_emission = || {
            self.ir_callee_arg_emits_owned_contract(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                Some(&sig),
            ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                self.ir_callee_arg_emits_owned_contract(
                    g,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(&sig),
                )
            })
        };

        // Terminal peel first: IR / collision paths may prefix `&` before reconcile runs.
        self.peel_stacked_amp_on_emitted_ref_binding(
            coerced,
            arg_expr,
            Some(&sig),
            arg_index,
            false,
        );

        // Ownership-collision: do not keep IR/heuristic `&` from a conflicting
        // Borrowed snapshot (draw_text homonyms). Confirmed shared-ref formals skip.
        if has_ownership_collision
            && !is_collection_key_site
            && crate::codegen::rust::call_signature_resolution::ownership_collision_blocks_autoborrow(
                simple,
            )
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &sig, param_idx,
            )
            && !global_confirms_shared_ref(param_idx)
            && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &sig, param_idx,
            )
        {
            crate::codegen::rust::call_signature_resolution::strip_collision_blocked_call_site_coercions(
                coerced,
            );
        }

        // Prefer-shared enforce without stripping IR-confirmed shared refs (bug_e0308).
        self.enforce_ir_ownership_preserving_confirmed_shared_ref(
            coerced,
            arg_expr,
            callee_name,
            arg_index,
            &sig,
            registry,
        );

        // Spurious `&mut` on owned Copy-aggregate formals (regression-060).
        self.peel_spurious_mut_borrow_on_owned_copy_aggregate(
            coerced,
            callee_name,
            arg_index,
            &sig,
        );

        // Stale `&` on owned user free-fn formals (circular-dep / multipass).
        let registry_lookup = self.signature_lookup_callee_name(callee_name);
        let skip_stale_borrow = !registry_lookup.contains("::")
            && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            && crate::codegen::rust::call_site_borrow::skip_stale_borrow_on_owned_user_free_fn_with_global(
                registry,
                self.global_signature_registry.as_deref(),
                callee_name,
                &sig,
                param_idx,
                arg_index,
                registry_lookup.as_ref(),
            );
        if (skip_stale_borrow || local_move_owned_text)
            && (coerced.starts_with("&mut ")
                || (coerced.starts_with('&') && !coerced.starts_with("&mut ")))
            && !self.ir_callee_arg_expects_mut_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                Some(&sig),
            )
        {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }

        // Shared-borrow reapply when IR used a stale stub and the refreshed sig borrows.
        // Skip on ownership collision unless codegen confirmed shared-ref emission.
        let allow_shared = if import_alias_resolved {
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || global_confirms_shared_ref(param_idx)
        } else {
            !has_ownership_collision
                || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || global_confirms_shared_ref(param_idx)
        };
        if allow_shared
            && !skip_stale_borrow
            && !local_move_owned_text
            && !crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                &sig,
                arg_index,
            )
            && !crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && !crate::codegen::rust::expression_helpers::is_reference_expression(arg_expr)
        {
            let skip_recursive_owned = matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.callee_is_recursive_self_call(callee_name)
                        && self.current_function_params.iter().any(|p| p.name == *name)
                        && !self.emitted_rust_ref_formals.contains(name)
                        && !self.str_ref_optimized_params.contains(name.as_str())
            );
            if !skip_recursive_owned {
                let arg_already_rust_ref = matches!(
                    arg_expr,
                    Expression::Identifier { name, .. }
                        if self.identifier_binding_already_rust_ref(name)
                );
                if arg_already_rust_ref {
                    let lookup_callee = self.signature_lookup_callee_name(callee_name);
                    let cross_crate_import = self.is_import_alias_cross_crate_call(callee_name)
                        || lookup_callee.as_ref().contains("::");
                    let dep_emits_shared = (cross_crate_import || import_alias_resolved)
                        && self.global_signature_registry.as_ref().is_some_and(|g| {
                            let lookup_ref = lookup_callee.as_ref();
                            let gs = if import_alias_resolved {
                                g.get_signature(lookup_ref)
                            } else {
                                let simple = lookup_ref.rsplit("::").next().unwrap_or(lookup_ref);
                                g.get_signature(lookup_ref)
                                    .or_else(|| g.get_signature(simple))
                            };
                            gs.is_some_and(|gs| {
                                    if crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                                        gs,
                                        arg_index,
                                    ) {
                                        return false;
                                    }
                                    let pidx = gs.arg_param_index(arg_index);
                                    crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                        gs, pidx,
                                    ) && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                        gs, pidx,
                                    )
                                })
                        });
                    if dep_emits_shared {
                        // Path-dep metadata: explicit `&` at import boundary even when the
                        // caller formal was demoted to `&str` / `&Vec` (apps/wj-find).
                        if let Expression::Identifier { name, .. } = arg_expr {
                            if !coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                                *coerced = format!("&{name}");
                            }
                        }
                    } else {
                        // Binding is already `&T` / `&mut T` in Rust — never prefix another `&`
                        // (`take_in_edges(&csr)` → `&&mut DenseCsr`).
                        *coerced =
                            crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                                .to_string();
                        // Keep `.clone()` when the slot is owned (iterator `push(item)` into
                        // `Vec<T>`). Only strip clone for true reborrows into `&` / `&mut`.
                        let wants_owned = crate::ir::signature_bridge::call_site_expects_owned_pass(
                        &sig, param_idx,
                    ) || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    );
                        if !wants_owned {
                            let borrow_slot =
                                crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                                    &sig, param_idx,
                                );
                            if borrow_slot
                            || (!self.must_preserve_auto_clone_for_reuse(arg_expr)
                                && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(
                                    arg_expr,
                                ))
                        {
                            crate::codegen::rust::expression_utilities::strip_trailing_clone(
                                coerced,
                            );
                        }
                        }
                    }
                } else {
                    // Fresher-sig shared-borrow reapply via IR contract (not should_borrow).
                    let key_receiver =
                        crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                            callee_name,
                            receiver_type_name,
                            &sig,
                        );
                    let is_ck = self.is_collection_key_lookup_at_site(
                        &sig,
                        arg_index,
                        key_receiver.as_deref(),
                    );
                    // Map/set key borrows applied in apply_ir must not be peeled here when
                    // the callee is type-qualified (`HashMap::get`) but `sig` still reflects
                    // a homonym stub (`NoteStore::get`).
                    if is_ck && coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                        // keep existing borrow
                    } else if matches!(
                        arg_expr,
                        Expression::Call { .. } | Expression::MethodCall { .. }
                    ) {
                        // call temps autoborrow — never `&callee()`.
                    } else if !local_move_owned_text {
                        let callee_owned_copy_scalar =
                            crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                                &sig,
                                arg_index,
                            );
                        if callee_owned_copy_scalar && !is_ck {
                            if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                                if let Expression::Identifier { name, .. } = arg_expr {
                                    let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                        coerced,
                                    );
                                    if base == name.as_str() {
                                        *coerced = name.clone();
                                    } else {
                                        *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                                            coerced,
                                        );
                                    }
                                } else {
                                    *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                                        coerced,
                                    );
                                }
                            }
                        } else if !callee_owned_copy_scalar || is_ck {
                            let mut expected =
                                crate::ir::signature_bridge::safety_type_from_signature_param(
                                    &sig, param_idx,
                                );
                            if is_ck {
                                expected.ownership = OwnedType::Ref(Region::fresh(4));
                            }
                            let actual =
                                self.infer_actual_safety_type(arg_expr, coerced.as_str());
                            crate::ir::coercion::enforce_ownership_contract_on_coerced_arg(
                                coerced, &actual, &expected,
                            );
                        }
                    }
                }
            }
        }

        // Mut-borrow from signature / codegen-recorded mut slots.
        // Defining-module owned Custom formals (field-forward restore / bare emit) must
        // not re-acquire `&mut` from stale MutBorrowed layered stubs.
        let ast_owned_slot = receiver_type_name.is_some_and(|rt| {
            self.struct_method_ast_formal_param_types
                .get(rt)
                .and_then(|methods| methods.get(simple))
                .and_then(|formals| formals.get(arg_index))
                .is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !self.is_type_copy(t)
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                })
                // AST bare `Vec`/`Custom` is not an owned slot when analysis/emission
                // already inferred MutBorrowed (`fill(buf: Vec<f32>)` → `&mut Vec`).
                && !matches!(
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                        &sig, arg_index,
                    ),
                    crate::analyzer::OwnershipMode::MutBorrowed
                )
                && !sig
                    .param_types
                    .get(param_idx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                && !self.ir_sig_arg_expects_mut_borrow(&sig, arg_index)
        });
        let project_owned_slot = receiver_type_name.is_some_and(|rt| {
            self.resolve_method_function_signature(
                rt,
                simple,
                user_arg_count.unwrap_or(arg_index + 1),
            )
            .is_some_and(|resolved| {
                let ridx = resolved.arg_param_index(arg_index);
                (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &resolved, ridx,
                ) || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    &resolved, ridx,
                ) || matches!(
                    resolved.param_ownership.get(ridx),
                    Some(crate::analyzer::OwnershipMode::Owned)
                )) && !resolved
                    .param_types
                    .get(ridx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)))
            })
        });
        let owned_slot = ast_owned_slot
            || project_owned_slot
            || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &sig, param_idx,
            )
            || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                &sig, param_idx,
            )
            || crate::ir::signature_bridge::call_site_expects_owned_pass(&sig, param_idx)
            || matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                    &sig, arg_index,
                ),
                crate::analyzer::OwnershipMode::Owned,
            );
        let wants_mut = !owned_slot
            && (self.ir_callee_arg_expects_mut_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                Some(&sig),
            ) || self.ir_sig_arg_expects_mut_borrow(&sig, arg_index));
        if (!has_ownership_collision || wants_mut)
            && wants_mut
            && !coerced.starts_with("&mut ")
            && self.arg_fills_mut_slot(arg_expr, &sig, arg_index)
        {
            // Already-emitted `&mut T` / `&T` bindings reborrow by value of the binding.
            let already_ref_binding = matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.identifier_binding_already_rust_ref(name)
            );
            if already_ref_binding {
                *coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                    .to_string();
                // Mut reborrow never needs `.clone()` on an already-`&mut` binding.
                if !self.must_preserve_auto_clone_for_reuse(arg_expr)
                    && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(
                        arg_expr,
                    )
                {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
                }
            } else {
                crate::codegen::rust::expression_utilities::apply_mut_borrow_coercion(
                    arg_expr,
                    coerced,
                    &self.current_function_params,
                    &self.inferred_mut_borrowed_params,
                    true,
                );
            }
        }

        // Owned formals: strip stale `&` / `&mut`. Prefer *any* layered signature
        // candidate that confirms owned emission (defining-module refresh beats a
        // stale Borrowed stub — dogfood `policy: Policy`).
        self.peel_stale_borrow_for_multi_candidate_owned_formal(
            coerced,
            arg_expr,
            callee_name,
            arg_index,
            &sig,
            registry,
            wants_mut,
        );

        // Recursive same-fn call into owned formal emitted by this function.
        self.strip_recursive_owned_formal_stale_borrow(coerced, arg_expr, callee_name);

        // Prefer defining-module shared-text formals (`path: &str`) over stale owned stubs
        // before the IR text/collection finalize pass (regression-049).
        // Type-qualified callees never consult bare method homonyms (`log::error`).
        let mut text_sig_candidates: Vec<Option<crate::analyzer::FunctionSignature>> = self
            .global_signature_registry
            .as_ref()
            .map(|g| {
                crate::codegen::rust::signature_promotion::callee_signature_lookup_candidates(
                    g,
                    callee_name,
                )
            })
            .unwrap_or_default()
            .into_iter()
            .map(Some)
            .collect();
        text_sig_candidates.extend(
            crate::codegen::rust::signature_promotion::callee_signature_lookup_candidates(
                registry,
                callee_name,
            )
            .into_iter()
            .map(Some),
        );
        text_sig_candidates.push(Some(sig.clone()));
        let mut text_sig =
            crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature(
                text_sig_candidates,
            )
            .unwrap_or_else(|| sig.clone());
        let pidx_for_upgrade = text_sig.arg_param_index(arg_index);
        let type_qualified =
            crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                callee_name,
            );
        let text_challengers: Vec<Option<&crate::analyzer::FunctionSignature>> = if type_qualified {
            vec![
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(callee_name)),
                registry.get_signature(callee_name),
            ]
        } else {
            vec![
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(callee_name)),
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(simple)),
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.find_unique_signature_ending_with(simple)),
                registry.get_signature(callee_name),
                registry.get_signature(simple),
                registry.find_unique_signature_ending_with(simple),
            ]
        };
        for challenger in text_challengers {
            text_sig = crate::codegen::rust::signature_promotion::prefer_shared_text_ref_signature(
                Some(text_sig),
                challenger,
                pidx_for_upgrade,
            )
            .unwrap_or_else(|| sig.clone());
        }
        text_sig =
            crate::codegen::rust::signature_promotion::local_user_fn_beats_runtime_std_homonym(
                registry,
                callee_name,
                text_sig,
            );
        self.restore_std_collection_key_contract(&mut text_sig, callee_name, receiver_type_name);
        // Trait AST `string` beats prefer_shared_text_ref / impl-body `&str` refresh
        // (`authenticate(email: string, password: string)`).
        crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
            &self.signature_registry,
            simple,
            &mut text_sig,
        );
        if let Some(g) = self.global_signature_registry.as_ref() {
            crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                g,
                simple,
                &mut text_sig,
            );
        }

        let arg_already_rust_ref = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.identifier_binding_already_rust_ref(name)
                    || self.str_ref_optimized_params.contains(name.as_str())
                    || self.inferred_borrowed_params.contains(name)
        );
        let skip_borrow_finalize = matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && (coerced.ends_with(".to_string()")
            || coerced.ends_with(".to_owned()"))
            && {
                let pidx = sig.arg_param_index(arg_index);
                crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                    &sig, pidx,
                ) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx)
            };
        if !skip_borrow_finalize
            && !(has_ownership_collision
                && crate::codegen::rust::call_signature_resolution::ownership_collision_blocks_autoborrow(
                    callee_name,
                )
                && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &sig,
                    sig.arg_param_index(arg_index),
                )
                && matches!(
                    arg_expr,
                    Expression::Identifier { .. } | Expression::Literal { .. }
                ))
        {
            // FieldAccess still finalizes under collision (regression-049 confirmed `&str`).
            crate::codegen::rust::string_utilities::finalize_borrowed_text_call_site_arg(
                Some(&text_sig),
                arg_index,
                receiver_type_name,
                arg_expr,
                coerced,
                arg_already_rust_ref,
            );
        }
        if matches!(
            arg_expr,
            Expression::FieldAccess { .. } | Expression::Index { .. }
        ) {
            let pidx = text_sig.arg_param_index(arg_index);
            *coerced = self.ensure_ref_for_owned_string_field_when_callee_expects_str(
                &Some(text_sig.clone()),
                pidx,
                arg_expr,
                coerced.clone(),
                false,
            );
            // Owned plain WJ `string` formals (trait `authenticate(email: string)`) must
            // receive field moves/clones — never force `&request.email` from stale
            // body-converged `&str` emission on the impl.
            let owned_plain_string =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &text_sig, pidx,
                ) || crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                    &text_sig, pidx,
                ) || crate::ir::signature_bridge::call_site_expects_owned_pass(&text_sig, pidx)
                    || (matches!(
                        text_sig.param_ownership.get(pidx),
                        Some(crate::analyzer::OwnershipMode::Owned)
                    ) && crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                        &text_sig, pidx,
                    ))
                    || self.global_signature_registry.as_ref().is_some_and(|g| {
                        crate::codegen::rust::call_signature_resolution::global_trait_owned_plain_string_arg(
                            g, simple, arg_index,
                        )
                    });
            if owned_plain_string && coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                    coerced,
                );
            }
            if !owned_plain_string
                && !coerced.starts_with('&')
                && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &text_sig, pidx,
                )
                && (crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                    &text_sig, pidx,
                ) || text_sig.param_types.get(pidx).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                        || matches!(
                            t,
                            Type::Reference(inner)
                                if crate::codegen::rust::types::is_windjammer_text_type(inner)
                        )
                }))
                && self
                    .infer_expression_type(arg_expr)
                    .as_ref()
                    .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
            {
                *coerced = format!("&{coerced}");
            }
        }

        // Re-apply IR collection-key / string-literal finalize after owned peels so
        // HashMap::get / Set::contains keep `&K` (and strip `&&` on shared bindings).
        self.finalize_ir_collection_key_arg(
            coerced,
            arg_expr,
            callee_name,
            &text_sig,
            arg_index,
            receiver_type_name,
        );
        crate::codegen::rust::string_utilities::finalize_string_literal_call_site_arg(
            Some(&text_sig),
            arg_index,
            Some(simple),
            arg_expr,
            coerced,
            receiver_type_name,
            Some(self.enum_variant_types.as_map()),
        );
        if self.is_collection_key_lookup_at_site(
            &text_sig,
            arg_index,
            crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                callee_name,
                receiver_type_name,
                &text_sig,
            )
            .as_deref(),
        ) && matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) {
            if coerced.ends_with(".to_string()") {
                if let Some(stripped) = coerced.strip_suffix(".to_string()") {
                    *coerced = stripped.to_string();
                }
            }
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr,
                coerced,
            );
        }

        // Vec locals into `&Vec<T>` formals (signature-driven; not in apply_ir).
        *coerced =
            crate::codegen::rust::call_site_borrow::maybe_borrow_owned_vec_local_for_ref_formal(
                self,
                &text_sig,
                arg_index,
                arg_expr,
                std::mem::take(coerced),
                receiver_type_name,
                Some(simple),
                user_arg_count,
            );
        // Owned Vec/non-Copy formals: stale `&binding` from reuse must become `.clone()`
        // (ReBAC `contains_string(&out)` into `items: Vec<String>`).
        {
            let owned_pidx = text_sig.arg_param_index(arg_index);
            let callee_emits_shared = !global_or_local_confirms_owned_emission()
                && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &text_sig, owned_pidx,
                ) || global_confirms_shared_ref(owned_pidx));
            let bare_is_vec = text_sig
                .formal_param_type(owned_pidx)
                .or_else(|| text_sig.param_types.get(owned_pidx))
                .is_some_and(|t| {
                    let bare = match t {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    bare.is_vec_type()
                });
            let analyzer_borrows_vec = matches!(
                text_sig.param_ownership.get(owned_pidx),
                Some(
                    crate::analyzer::OwnershipMode::Borrowed
                        | crate::analyzer::OwnershipMode::MutBorrowed
                )
            );
            let owned_slot = !callee_emits_shared
                && (global_or_local_confirms_owned_emission()
                    || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &text_sig, owned_pidx,
                    )
                    || (crate::ir::signature_bridge::call_site_expects_owned_pass(
                        &text_sig, owned_pidx,
                    ) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &text_sig, owned_pidx,
                    ))
                    || (bare_is_vec
                && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &text_sig, owned_pidx,
                )
                // Analyzer-Borrowed / IR shared-ref Vec formals keep `&walls`
                // (cross-file `check_collisions`); bare WJ `Vec` alone is not owned.
                && !analyzer_borrows_vec
                && !crate::ir::signature_bridge::call_site_expects_shared_borrow(
                    &text_sig, owned_pidx,
                )
                && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &text_sig, owned_pidx,
                ) || matches!(
                    text_sig.param_ownership.get(owned_pidx),
                    Some(crate::analyzer::OwnershipMode::Owned)
                ) || text_sig.formal_param_type(owned_pidx).is_some_and(|t| {
                    t.is_vec_type()
                }))));
            if coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && owned_slot
                && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    registry,
                    callee_name,
                    Some(&text_sig),
                    arg_index,
                )
            {
                let key_receiver =
                    crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                        callee_name,
                        receiver_type_name,
                        &text_sig,
                    );
                let is_map_key_lookup = self.is_collection_key_lookup_at_site(
                    &text_sig,
                    arg_index,
                    key_receiver.as_deref(),
                ) || self.is_collection_key_lookup_at_site(
                    &sig,
                    arg_index,
                    key_receiver.as_deref(),
                );
                if !is_map_key_lookup {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                    .to_string();
                let needs_clone = match arg_expr {
                    Expression::Identifier { name, .. } => {
                        self.auto_clone_analysis.as_ref().is_some_and(|a| {
                            a.needs_clone(name, self.current_statement_idx).is_some()
                                || (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                    &text_sig, owned_pidx,
                                ) && a.needs_clone_anywhere(name))
                        })
                    }
                    _ => false,
                };
                // Copy identity (unit enums / aggregates) auto-copies — peel
                // stale `&weather` to `weather`, never `weather.clone()`. Only non-Copy
                // reuse needs `.clone()` here (scalar Copy already skipped below).
                let formal_ty = text_sig
                    .formal_param_type(owned_pidx)
                    .or_else(|| text_sig.param_types.get(owned_pidx));
                let copy_identity = self.call_arg_is_copy_identity(arg_expr, formal_ty)
                    || matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.binding_is_copy_pass_by_value_scalar(name)
                                || self.binding_name_is_copy(name)
                                || self.current_function_params.iter().any(|p| {
                                    p.name == *name
                                        && matches!(
                                            &p.type_,
                                            Type::Custom(n) if self.enum_is_unit_copy(n)
                                        )
                                })
                    );
                *coerced = if copy_identity {
                    base
                } else if needs_clone
                    && !matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.binding_is_copy_pass_by_value_scalar(name)
                    )
                {
                    format!("{base}.clone()")
                } else {
                    // `&Vec` into an owned/`Vec` formal is never valid; clone mut locals.
                    match arg_expr {
                        Expression::Identifier { name, .. }
                            if self.local_var_types.get(name).is_some_and(|t| {
                                t.is_vec_type()
                            }) =>
                        {
                            format!("{base}.clone()")
                        }
                        _ => base,
                    }
                };
                }
            }
        }

        // Terminal: owned `string` formals must not keep `&"lit".to_string()`.
        let text_param_idx = text_sig.arg_param_index(arg_index);
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && coerced.ends_with(".to_string()")
            && (crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                callee_name,
            ) || (crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                &text_sig, text_param_idx,
            ) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &text_sig, text_param_idx,
            )) || crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                &text_sig, arg_index,
            ) || crate::ir::signature_bridge::call_site_expects_owned_pass(
                &text_sig, text_param_idx,
            ))
        {
            *coerced = coerced.trim_start_matches('&').to_string();
        }

        if coerced.ends_with(".to_string().clone()") || coerced.ends_with(".to_owned().clone()") {
            crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
        }

        // Pattern / `&str` formals: `"lit".to_string()` / `String::from("lit")` → `"lit"`.
        // An `extern fn` formal is an `FfiString` the call site converts to: never a `&str` to normalize.
        let expects_str_ref = !text_sig.is_extern
            && !self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
            && (crate::codegen::rust::string_utilities::method_call_arg_expects_pattern_str(
            simple,
            arg_index,
            Some(&text_sig),
            receiver_type_name,
            receiver_type_name.is_some_and(|rt| {
                crate::codegen::rust::types::is_windjammer_text_type(&Type::Custom(rt.to_string()))
                    || rt == "str"
                    || rt.ends_with("::String")
                    || rt.ends_with("::str")
            }),
            registry,
        ) || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
            &text_sig, text_param_idx,
        ) || text_sig
            .param_types
            .get(text_param_idx)
            .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
            // Methods with Borrowed WJ `string` formals lower to Rust `&str`.
            || (text_sig.has_self_receiver_slot()
                && crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                    &text_sig, text_param_idx,
                )
                && matches!(
                    text_sig.param_ownership.get(text_param_idx),
                    Some(crate::analyzer::OwnershipMode::Borrowed)
                ))
            // P3.665: path-dep / import-alias demoted `&str` (notes-api `qs_get` key)
            // when local text_sig still looks owned before metadata refresh lands.
            || self.cross_crate_dep_arg_confirms_shared(callee_name, arg_index));
        if expects_str_ref {
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr,
                coerced,
            );
        }

        self.ensure_shared_borrow_on_match_arm_readonly_text(
            coerced, arg_expr, &text_sig, arg_index,
        );

        // Runtime-std WJ-owned / Rust-borrowed slots (`json::get` `&Value`) — signature
        // registry, never module-name lists.
        let runtime_std_borrow =
            crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                registry,
                callee_name,
                Some(&text_sig),
                arg_index,
            );
        if runtime_std_borrow
            && !coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
            && matches!(
                arg_expr,
                Expression::Identifier { .. } | Expression::FieldAccess { .. }
            )
            && !matches!(
                arg_expr,
                Expression::Identifier { name, .. } if self.identifier_already_ref(name)
            )
        {
            crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
        }

        // Empty/stub WJ sigs: type-qualified associated + unresolved instance builders
        // still auto-own bare string lits (signature-driven; no `new`/`from` name lists).
        // P3.665: never re-own when path-dep / import-alias slot emits shared `&str`.
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && !self.cross_crate_dep_arg_confirms_shared(callee_name, arg_index)
            && (crate::codegen::rust::string_utilities::type_qualified_associated_string_literal_needs_rust_owned_string(
            callee_name,
            arg_index,
            Some(&text_sig),
            registry,
            self.global_signature_registry.as_deref(),
        ) || crate::codegen::rust::string_utilities::unresolved_instance_method_string_literal_needs_rust_owned_string(
            simple,
            arg_index,
            Some(&text_sig),
            registry,
            self.global_signature_registry.as_deref(),
            receiver_type_name,
        )) && !crate::codegen::rust::string_utilities::already_owned_string_expr(coerced)
        {
            *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                coerced.trim_start_matches('&'),
            );
        }

        self.strip_stale_amp_on_already_ref_arg(arg_expr, coerced);

        // Mixed-forwarder / owned-outer / reuse-clone / pure-forwarding: IR coercion
        // for self-receiver calls, then shared helpers. Copy-aggregate peel runs after
        // so `&through` into owned `Lsn` is still stripped (regression-060).
        self.apply_post_ir_forwarder_owned_outer_and_reuse(
            coerced,
            arg_expr,
            callee_name,
            &sig,
            arg_index,
            receiver,
            receiver_type_name,
            is_collection_key_site,
        );

        // After shared-borrow reapply: Copy-aggregate caller → owned Copy-aggregate
        // callee must not keep stale `&` (regression-060).
        self.peel_copy_aggregate_caller_into_owned_callee(
            coerced,
            arg_expr,
            callee_name,
            &text_sig,
            arg_index,
            receiver_type_name,
            is_collection_key_site,
        );

        // Signature-driven numeric formals (usize index/capacity, int→float).
        // Use the call-site contract `sig`, not `text_sig` — suffix refresh of
        // `insert` can pick Vec::insert (usize) over HashMap::insert (K, V).
        self.apply_post_ir_numeric_formal_casts(
            coerced,
            arg_expr,
            callee_name,
            arg_index,
            &sig,
            receiver_type_name,
            receiver,
        );

        // Terminal: strip collision-blocked borrows again after text/forwarder
        // finalize may have re-applied `&` from a conflicting Borrowed snapshot.
        let collision_simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        if has_ownership_collision
            && !is_collection_key_site
            && crate::codegen::rust::call_signature_resolution::ownership_collision_blocks_autoborrow(
                collision_simple,
            )
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &sig, param_idx,
            )
            && !global_confirms_shared_ref(param_idx)
            && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &sig, param_idx,
            )
            && matches!(
                arg_expr,
                Expression::Identifier { .. } | Expression::Literal { .. }
            )
        {
            crate::codegen::rust::call_signature_resolution::strip_collision_blocked_call_site_coercions(
                coerced,
            );
        }

        // Normalize `String::from("…").to_string()` left by stacked owned-literal paths.
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && crate::codegen::rust::string_utilities::already_owned_string_expr(coerced)
            && !self.is_collection_key_lookup_at_site(
                &text_sig,
                arg_index,
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    &text_sig,
                )
                .as_deref(),
            )
        {
            *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(coerced);
        }

        // Terminal: recursive same-fn call into an owned formal emitted by *this*
        // function — strip `&` re-applied by later text/forwarder/vec finalize
        // (ReBAC `resolve_check(&policy)` into `policy: Policy`).
        self.strip_recursive_owned_formal_stale_borrow(coerced, arg_expr, callee_name);

        // Terminal: `vec[i]` into owned non-Copy / Custom formals — reconcile may strip
        // IR `.clone()` when a stale Borrowed snapshot briefly applies `&` then peels it
        // (`col_string(rows[0], …)` E0507). Reuse the same IR helper as call-site coerce.
        if matches!(arg_expr, Expression::Index { .. }) {
            *coerced = self.ensure_owned_move_clone_for_reuse(
                arg_expr,
                coerced,
                &sig,
                param_idx,
                callee_name,
                arg_index,
            );
        }

        // Terminal: borrowed `for item in vec` elems into shared-text callees — pass
        // bare `item` (Rust autoref), not `&item` (E0308 / wj-cli-args scan gate).
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.borrowed_iterator_vars.contains(name)
                && self.ir_sig_arg_expects_shared_borrow(&sig, param_idx)
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced);
                if base == name.as_str() {
                    *coerced = base.to_string();
                }
            }
        }

        // Terminal: preregistered / registry-owned formals beat stale borrow reapply
        // (`display_text(color)`, `apply_patch_delete(key.clone())`).
        // Never strip forward-ref borrows inside `if` (`key_in_latest_base(&key)`).
        let forward_ref_keeps_borrow = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.in_if_condition
                    && (self.current_fn_forward_ref_if_params.contains(name)
                        || self.current_fn_mixed_forwarder_params.contains(name))
        );
        if coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && !forward_ref_keeps_borrow
            && !is_collection_key_site
            && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            && (self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
                || Self::sig_arg_confirms_owned_emission(&sig, arg_index)
                || self.ir_callee_arg_emits_owned_contract(
                    registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(&sig),
                )
                || self.global_signature_registry.as_ref().is_some_and(|g| {
                    self.ir_callee_arg_emits_owned_contract(
                        g,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(&sig),
                    )
                }))
        {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }

        // Terminal: global method metadata (`WalSegment::append_put`) for vec literals
        // and helper returns when local receiver inference lagged.
        self.maybe_borrow_vec_or_helper_from_global_metadata(
            coerced,
            arg_expr,
            callee_name,
            arg_index,
            receiver_type_name,
            registry,
        );

        // cross-module registry ownership can lag defining-module
        // Rust emission (demoted caller formals, shared-ref callees). Reconcile from
        // caller binding shape + owned/shared emission contracts — signature-driven.
        self.reconcile_multipass_demoted_caller_and_shared_callee_terminal(
            coerced,
            arg_expr,
            &sig,
            param_idx,
            callee_name,
            arg_index,
            registry,
            user_arg_count,
            &global_confirms_shared_ref,
        );

        if crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            *coerced = coerced[1..].to_string();
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.local_owned_binding_shadows_formal(name)
                && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                )
                    || crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                        &sig, arg_index,
                    ))
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                *coerced = coerced.trim_start_matches('&').to_string();
            }
        }
        self.peel_fn_trait_or_closure_call_arg(coerced, arg_expr, callee_name, &sig, arg_index);

        // Reuse clones for owned non-Copy params live in
        // `ensure_owned_move_clone_for_reuse` (auto_clone + later-owned-pass).
        // A blanket `.clone()` on every local-receiver owned slot undoes last-use
        // Identity (`out.columns.push(col)`).

        let wants_shared_terminal = global_confirms_shared_ref(param_idx)
            || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
            || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
            || self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index);
        if wants_shared_terminal && coerced.ends_with(".clone()") {
            let base = coerced.trim_end_matches(".clone()").trim();
            // Demoted caller `&T` is already shared — bare pass (P3.390).
            *coerced = if let Expression::Identifier { name, .. } = arg_expr {
                if self.emitted_rust_ref_formals.contains(name)
                    || self.caller_formal_emitted_shared_ref(name)
                    || self.identifier_already_ref(name)
                {
                    name.to_string()
                } else if base.starts_with('&') {
                    base.to_string()
                } else {
                    format!("&{base}")
                }
            } else if base.starts_with('&') {
                base.to_string()
            } else {
                format!("&{base}")
            };
        }

        self.peel_owned_literal_when_stdlib_expects_str_ref(
            callee_name,
            arg_index,
            arg_expr,
            coerced,
        );
    }


    pub(crate) fn peel_fn_trait_or_closure_call_arg(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        _callee_name: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) {
        let pidx = sig.arg_param_index(arg_index);
        // Signature-/AST-driven only: never key off callee leaf names (`spawn`, …).
        // Temporary until coerce/enforce always win; delete when suite proves Identity.
        let explicit_move_closure = matches!(
            arg_expr,
            Expression::Binary {
                op: crate::parser::BinaryOp::Or,
                left,
                ..
            } if matches!(
                &**left,
                Expression::Identifier { name, .. } if name == "move"
            )
        );
        if matches!(arg_expr, Expression::Closure { .. })
            || explicit_move_closure
            || sig
                .formal_param_type(pidx)
                .or_else(|| sig.param_types.get(pidx))
                .is_some_and(
                    crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait,
                )
        {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }
    }
}
