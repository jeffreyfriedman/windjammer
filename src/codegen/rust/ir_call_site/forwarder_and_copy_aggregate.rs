//! Forwarder owned outer formals and reuse, and copy-aggregate callers into owned callees.

use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Mixed-forwarder / owned-outer / reuse-clone / pure-forwarding strip.
    ///
    /// Uses IR `compute_coercion` for self-receiver calls, then the shared forwarder
    /// helpers. `receiver` is the method object (`None` for free-function calls).
    pub(crate) fn apply_post_ir_forwarder_owned_outer_and_reuse(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
        receiver: Option<&Expression<'ast>>,
        receiver_type_name: Option<&str>,
        is_collection_key_site: bool,
    ) {
        let slot_sig = if let (Some(rt), Some(recv)) = (receiver_type_name, receiver) {
            if crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(recv) {
                let method = callee_name.rsplit("::").next().unwrap_or(callee_name);
                let qualified = format!("{rt}::{method}");
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(&qualified).cloned())
                    .unwrap_or_else(|| sig.clone())
            } else {
                sig.clone()
            }
        } else {
            sig.clone()
        };
        let (wants_ref, wants_owned) =
            self.call_site_slot_wants_ref_and_owned_for(&slot_sig, arg_index, callee_name);
        let pidx = slot_sig.arg_param_index(arg_index);
        let is_collection_key = is_collection_key_site || {
            let key_receiver =
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    sig,
                );
            self.is_collection_key_lookup_at_site(sig, arg_index, key_receiver.as_deref())
        };

        if let (Some(object), Expression::Identifier { name, .. }) = (receiver, arg_expr) {
            let receiver_is_self =
                crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(object);
            let caller_owned_param = self
                .current_function_params
                .iter()
                .any(|p| p.name == *name && !self.emitted_rust_ref_formals.contains(name));
            let is_mixed_forwarder = self.current_fn_mixed_forwarder_params.contains(name);
            // `self.notes.get(id)` inside `fn get` — field receiver + homonym method name
            // must not run same-fn forwarder peel (strip `&id` meant for HashMap::get).
            if receiver_is_self && (caller_owned_param || is_mixed_forwarder) && !is_collection_key
            {
                let body: Vec<_> = self.current_function_body.to_vec();
                let if_facade_param =
                    self.param_used_in_if_with_condition_and_branches(&body, name);
                let mixed_forward_ref =
                    (is_mixed_forwarder || if_facade_param) && self.in_if_condition;
                let actual = self.infer_call_arg_actual_safety_type(arg_expr, coerced.as_str());
                let expected =
                    crate::ir::signature_bridge::safety_type_from_signature_param(&slot_sig, pidx);
                let kind = crate::ir::coercion::compute_coercion(&actual, &expected);
                let forward_ref_borrow_owned_outer =
                    wants_ref && !wants_owned && self.caller_owned_non_copy_formal(name);
                let local_into_owned_text =
                    self.local_should_move_into_owned_text_formal(name, &slot_sig, arg_index);
                if mixed_forward_ref
                    || forward_ref_borrow_owned_outer
                    || (matches!(
                        kind,
                        crate::ir::coercion::CoercionKind::Borrow
                            | crate::ir::coercion::CoercionKind::MutBorrow
                    ) && !self.caller_owned_non_copy_formal(name)
                        && !wants_owned
                        && !local_into_owned_text)
                {
                    if coerced.ends_with(".clone()") {
                        let base = coerced.trim_end_matches(".clone()").trim();
                        *coerced = format!("&{base}");
                    } else if !coerced.starts_with('&') {
                        *coerced = format!("&{coerced}");
                    }
                } else if matches!(kind, crate::ir::coercion::CoercionKind::Identity)
                    && coerced.starts_with('&')
                    && !coerced.starts_with("&mut ")
                    && self.caller_owned_non_copy_formal(name)
                {
                    *coerced = coerced.trim_start_matches('&').to_string();
                } else if wants_owned
                    && !wants_ref
                    && !mixed_forward_ref
                    && !self.current_fn_forward_ref_if_params.contains(name)
                    && coerced.starts_with('&')
                    && !coerced.starts_with("&mut ")
                {
                    let base = coerced.trim_start_matches('&');
                    let copy_aggregate = self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && self.is_type_copy(&p.type_)
                            && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
                    });
                    let needs_reuse = self
                        .auto_clone_analysis
                        .as_ref()
                        .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some());
                    *coerced = if copy_aggregate || base.ends_with(".clone()") {
                        base.trim_end_matches(".clone()").trim().to_string()
                    } else if needs_reuse {
                        format!("{base}.clone()")
                    } else {
                        base.trim().to_string()
                    };
                }
            }
            if !is_collection_key {
                self.apply_forward_ref_and_mixed_forwarder_call_coercion(
                    coerced,
                    arg_expr,
                    Some(object),
                    wants_ref,
                    wants_owned,
                );
            }
        }

        if !is_collection_key {
            self.finalize_owned_outer_formal_call_arg(coerced, arg_expr, wants_ref, wants_owned);
        }

        let callee_owned_text_slot = self.callee_arg_emits_owned_contract(callee_name, arg_index);

        if !wants_ref && !is_collection_key {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                    && self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    })
                    && callee_owned_text_slot
                    && !coerced.ends_with(".to_string()")
                {
                    *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                        crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
                    );
                }
            } else if crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                && callee_owned_text_slot
                && !coerced.ends_with(".to_string()")
                && !self.ir_callee_arg_expects_shared_borrow(
                    &self.signature_registry,
                    callee_name,
                    arg_index,
                    None,
                    Some(sig),
                )
            {
                *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                    crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
                );
            }
        }

        if wants_owned
            && !wants_ref
            && !is_collection_key
            && crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
            && callee_owned_text_slot
            && !coerced.ends_with(".to_string()")
            && !self.ir_callee_arg_expects_shared_borrow(
                &self.signature_registry,
                callee_name,
                arg_index,
                None,
                Some(sig),
            )
        {
            *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
            );
        }

        if wants_owned && !wants_ref && !is_collection_key && !coerced.ends_with(".clone()") {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                    && self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    })
                    && !coerced.ends_with(".to_string()")
                    && callee_owned_text_slot
                {
                    *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                        crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
                    );
                } else if self.for_loop_borrow_needed.contains(name)
                    && !self.local_should_move_into_owned_text_formal(name, sig, arg_index)
                {
                    let base =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(coerced);
                    if !base.starts_with('&') {
                        *coerced = format!("&{base}");
                    }
                // `&Copy` loop elems already owned via `*binding` — never append `.clone()`
                // (`*post.clone()` is E0614: clone autoderefs to i64).
                } else if self.borrowed_iterator_vars.contains(name)
                    && !coerced.starts_with('*')
                    && !self.binding_is_copy_pass_by_value_scalar(name)
                    && !crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                        self.current_function_return_type.as_ref(),
                    )
                {
                    *coerced = format!("{coerced}.clone()");
                } else if !self.match_arm_bindings.contains(name.as_str()) {
                    let needs_reuse_clone = self
                        .auto_clone_analysis
                        .as_ref()
                        .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some());
                    let skip_self = receiver.is_some_and(|object| {
                        crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                            object,
                        )
                    });
                    // Copy unit enums are not `caller_owned_non_copy_formal`
                    // when registry/unit detection is live; belt-and-suspenders skip.
                    let copy_identity = self.call_arg_is_copy_identity(arg_expr, None)
                        || self.binding_name_is_copy(name)
                        || self.current_function_params.iter().any(|p| {
                            p.name == *name
                                && matches!(
                                    &p.type_,
                                    Type::Custom(n) if self.enum_is_unit_copy(n)
                                )
                        });
                    if needs_reuse_clone
                        && self.caller_owned_non_copy_formal(name)
                        && !copy_identity
                        && !skip_self
                    {
                        if wants_ref
                            && !wants_owned
                            && !coerced.starts_with('&')
                            && !coerced.starts_with("&mut ")
                        {
                            *coerced = format!("&{coerced}");
                        } else {
                            *coerced = format!("{coerced}.clone()");
                        }
                    } else if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                        && !copy_identity
                        && !coerced.ends_with(".clone()")
                        && !coerced.ends_with(".to_string()")
                        && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            sig, pidx,
                        )
                        && !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                            sig, pidx,
                        )
                        && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            sig, pidx,
                        ) || crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(
                            sig, pidx,
                        ))
                    {
                        // demoted caller formal into owned callee.
                        let is_text = self.current_function_params.iter().any(|p| {
                            p.name == *name
                                && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                        });
                        if is_text {
                            *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
                            );
                        } else {
                            let base =
                                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced);
                            *coerced = format!("{base}.clone()");
                        }
                    }
                }
            }
        }

        if self.in_if_condition
            && wants_owned
            && !wants_ref
            && !coerced.ends_with(".clone()")
            && !coerced.starts_with('&')
        {
            if let Expression::Identifier { name, .. } = arg_expr {
                let body: Vec<_> = self.current_function_body.to_vec();
                let if_facade_forward_ref = self.current_fn_forward_ref_if_params.contains(name)
                    && self.param_used_in_if_with_condition_and_branches(&body, name);
                if if_facade_forward_ref && self.caller_owned_non_copy_formal(name) {
                    *coerced = format!("&{coerced}");
                } else if !if_facade_forward_ref && self.caller_owned_non_copy_formal(name) {
                    *coerced = format!("{coerced}.clone()");
                } else if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                    && !coerced.ends_with(".to_string()")
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        sig, pidx,
                    )
                    && !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx)
                    && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        sig, pidx,
                    ) || crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(
                        sig, pidx,
                    ))
                {
                    let is_text = self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    });
                    if is_text {
                        *coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                            crate::codegen::rust::expression_utilities::borrow_base_expr(coerced),
                        );
                    } else {
                        *coerced = format!("{coerced}.clone()");
                    }
                }
            }
        }

        if wants_ref && !wants_owned && matches!(arg_expr, Expression::Identifier { .. }) {
            if coerced.ends_with(".clone()") {
                let base = coerced.trim_end_matches(".clone()").trim();
                *coerced = if base.starts_with('&') {
                    base.to_string()
                } else {
                    format!("&{base}")
                };
            } else if !coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                *coerced = format!("&{coerced}");
            }
        }

        if !is_collection_key {
            self.maybe_pure_forwarding_strip_call_arg(
                coerced,
                arg_expr,
                Some(callee_name),
                Some(arg_index),
                Some(sig),
            );
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.local_should_move_into_owned_text_formal(name, &slot_sig, arg_index)
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                *coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                    .to_string();
            }
        }
        crate::codegen::rust::expression_utilities::collapse_redundant_clones(coerced);
    }


    /// Peel `&` / `(&x)` when a Copy-aggregate caller binding is passed into an
    /// owned Copy-aggregate formal (regression-060 `through: Lsn` → `other: Lsn`).
    ///
    /// Collection-key slots keep `&K`. Signature-driven — no method-name lists.
    pub(crate) fn peel_copy_aggregate_caller_into_owned_callee(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
        receiver_type_name: Option<&str>,
        is_collection_key_site: bool,
    ) {
        let Expression::Identifier { name, .. } = arg_expr else {
            return;
        };
        let trimmed = coerced.trim();
        if trimmed.starts_with("&mut ") {
            return;
        }
        if !trimmed.starts_with('&') && !(trimmed.starts_with('(') && trimmed.contains('&')) {
            return;
        }
        if is_collection_key_site
            || self.is_collection_key_lookup_at_site(
                sig,
                arg_index,
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    sig,
                )
                .as_deref(),
            )
        {
            return;
        }
        let caller_copy = self.current_function_params.iter().any(|p| {
            p.name == *name
                && crate::codegen::rust::call_site_borrow::bare_type_is_copy_aggregate_owned_formal(
                    &p.type_,
                    |ty| self.is_type_copy(ty),
                )
        });
        if !caller_copy {
            return;
        }
        let param_idx = sig.arg_param_index(arg_index);
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx) {
            return;
        }
        let callee_copy = crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
            sig, param_idx,
        ) || crate::codegen::rust::call_site_borrow::sig_formal_is_copy_aggregate_owned(
            sig,
            param_idx,
            |ty| self.is_type_copy(ty),
        ) || sig
            .formal_param_type(param_idx)
            .or_else(|| sig.param_types.get(param_idx))
            .is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                crate::codegen::rust::call_site_borrow::bare_type_is_copy_aggregate_owned_formal(
                    bare,
                    |ty| self.is_type_copy(ty),
                )
            });
        if !callee_copy {
            return;
        }
        let mut s = coerced.trim().to_string();
        loop {
            if crate::ir::coercion::parens_wrap_whole(&s) {
                let inner = s[1..s.len() - 1].trim().to_string();
                if inner.starts_with('&') || inner.starts_with("&mut ") {
                    s = inner;
                    continue;
                }
            }
            if s.starts_with("&mut ") {
                break;
            }
            if s.starts_with('&') {
                s = s[1..].trim().to_string();
                continue;
            }
            break;
        }
        *coerced = s;
    }
}
