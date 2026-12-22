//! Multipass-demoted callers against shared callees, and stale borrows on recursive self calls.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Terminal multipass ownership fixes when importer registry stubs disagree with
    // defining-module Rust emission (product gates).
    pub(super) fn reconcile_multipass_demoted_caller_and_shared_callee_terminal(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        sig: &crate::analyzer::FunctionSignature,
        param_idx: usize,
        callee_name: &str,
        arg_index: usize,
        registry: &SignatureRegistry,
        user_arg_count: Option<usize>,
        global_confirms_shared_ref: &impl Fn(usize) -> bool,
    ) {
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.caller_demoted_non_copy_formal_into_owned_callee(name)
                && !coerced.ends_with(".clone()")
                && !coerced.ends_with(".to_string()")
                && !coerced.ends_with(".to_owned()")
            {
                let callee_wants_shared = global_confirms_shared_ref(param_idx)
                    || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        sig, param_idx,
                    )
                    || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                        sig, param_idx,
                    )
                    || self.ir_callee_arg_expects_shared_borrow(
                        registry,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(sig),
                    );
                let callee_wants_owned = !callee_wants_shared
                    && (self.ir_callee_arg_emits_owned_contract(
                        registry,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(sig),
                    ) || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        sig, param_idx,
                    ) || crate::codegen::rust::signature_promotion::wj_registry_bare_owned_formal_slot(
                        sig, param_idx,
                    ));
                if callee_wants_owned {
                    let caller_text = self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    });
                    let callee_owned_text = sig.formal_param_type(param_idx).is_some_and(|t| {
                        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            && crate::codegen::rust::types::is_windjammer_text_type(t)
                    })
                        && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            sig, param_idx,
                        );
                    if caller_text && callee_owned_text {
                        if !crate::codegen::rust::string_utilities::already_owned_string_expr(
                            coerced,
                        ) {
                            *coerced =
                                crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                                    coerced,
                                );
                        }
                    } else {
                        let base =
                            crate::codegen::rust::expression_utilities::borrow_base_expr(coerced);
                        *coerced = format!("{base}.clone()");
                    }
                    return;
                }
            }
        }

        let callee_emits_owned =
            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx)
                || Self::sig_arg_confirms_owned_emission(sig, arg_index)
                || self.ir_callee_arg_emits_owned_contract(
                    registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(sig),
                )
                || self.global_signature_registry.as_ref().is_some_and(|g| {
                    self.ir_callee_arg_emits_owned_contract(
                        g,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(sig),
                    )
                });
        // Homonym shared-ref hits must not undo a confirmed owned formal on *this* sig
        // (Vec::remove Owned usize vs Blackboard::remove Borrowed).
        let callee_emits_owned = callee_emits_owned
            && (!global_confirms_shared_ref(param_idx)
                || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                )
                || Self::sig_arg_confirms_owned_emission(sig, arg_index));
        // P3.647b: owned emission wins over forwarding_borrow. Product BlendTree keeps
        // `clips: Vec<_>` while forwarding_borrow_params[clips]=true (forwarded into
        // demoted `sample_clip_pose(&Vec)`). Forcing `&clips` into that owned formal → E0308.
        if callee_emits_owned {
            if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                *coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                    coerced,
                );
            }
            return;
        }

        // Do NOT OR raw `forwarding_borrow_params` here — that dual-oracle bypassed
        // P3.589 / P3.647b denials inside `call_site_needs_shared_ref_at_emit`
        // (owned Vec emission with forwarding still set → re-borrow after peel).
        let wants_shared = global_confirms_shared_ref(param_idx)
            || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx)
            || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, param_idx)
            || self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index);
        if wants_shared
            && !coerced.starts_with("&mut ")
            && !coerced.ends_with(".to_string()")
            && !coerced.ends_with(".to_owned()")
            && !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
            // never re-borrow cast-to-usize after numeric formal peel.
            && !matches!(
                arg_expr,
                Expression::Call { .. }
                    | Expression::MethodCall { .. }
                    | Expression::Cast { .. }
            )
            && !coerced.contains(" as usize")
        {
            if coerced.ends_with(".clone()") {
                let base = coerced.trim_end_matches(".clone()").trim();
                *coerced = if base.starts_with('&') {
                    base.to_string()
                } else {
                    format!("&{base}")
                };
            } else if !coerced.starts_with('&') {
                if let Expression::Identifier { name, .. } = arg_expr {
                    if self.emitted_rust_ref_formals.contains(name)
                        || self.identifier_binding_already_rust_ref(name)
                    {
                        return;
                    }
                }
                *coerced = format!("&{coerced}");
            }
        }
    }


    /// Strip stale `&` on recursive calls into owned formals this function emits.
    pub(super) fn callee_is_recursive_self_call(&self, callee_name: &str) -> bool {
        self.current_function_name.as_deref().is_some_and(|cur| {
            if callee_name == cur {
                return true;
            }
            // Forwarding wrappers (`pub fn write` → `csv.write`) are not recursion.
            if crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                callee_name,
            ) {
                return false;
            }
            callee_name.rsplit("::").next().is_some_and(|s| s == cur)
        })
    }


    pub(super) fn strip_recursive_owned_formal_stale_borrow(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
    ) {
        let Expression::Identifier { name, .. } = arg_expr else {
            return;
        };
        let recursive = self.callee_is_recursive_self_call(callee_name);
        if recursive
            && self.current_function_params.iter().any(|p| p.name == *name)
            && !self.emitted_rust_ref_formals.contains(name)
            && !self.str_ref_optimized_params.contains(name.as_str())
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }
    }
}
