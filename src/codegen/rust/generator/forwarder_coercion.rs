//! Arguments a forwarding function passes on to its callee: strip, borrow, or wrap a callback.

use super::CodeGenerator;
use crate::analyzer::*;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Rust function calls do not auto-coerce owned non-Copy bindings to `&T` — emit `&binding`
    /// explicitly when the callee contract expects shared borrow (dogfood `engine.put(&key)`).
    pub(crate) fn callee_call_uses_rust_auto_borrow_for_owned_struct(
        &self,
        _arg_expr: &Expression<'ast>,
    ) -> bool {
        false
    }

    /// Borrow/clone coercion for forward-ref and mixed-forwarder facade params at self calls.
    pub(crate) fn apply_forward_ref_and_mixed_forwarder_call_coercion(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        receiver: Option<&Expression<'ast>>,
        callee_wants_shared_borrow: bool,
        callee_wants_owned: bool,
    ) {
        let Expression::Identifier { name, .. } = arg_expr else {
            return;
        };
        let Some(recv) = receiver else {
            return;
        };
        if !crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(recv) {
            return;
        }
        if self.emitted_rust_ref_formals.contains(name) {
            if coerced.ends_with(".clone()") {
                *coerced = coerced.trim_end_matches(".clone()").trim().to_string();
            }
            return;
        }
        let caller_owned = self.caller_keeps_owned_outer_formal(name);
        if self.in_if_condition && caller_owned {
            // Copy / owned-pass formals must stay by-value (`search.update(dt)` not `&dt`).
            // Forward-ref borrowing in `if` is only for non-Copy values that would move.
            // Copy aggregates (`through: Lsn`) are not scalar pass-by-value but still
            // must not gain `&through` into owned formals (regression-060).
            let caller_copy_aggregate = self.current_function_params.iter().any(|p| {
                p.name == *name
                    && self.is_type_copy(&p.type_)
                    && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
            });
            if self.caller_param_is_copy_pass_by_value(name) || caller_copy_aggregate {
                return;
            }
            if coerced.ends_with(".clone()") {
                let base = coerced.trim_end_matches(".clone()").trim();
                *coerced = format!("&{base}");
            } else if !coerced.starts_with('&') {
                *coerced = format!("&{coerced}");
            }
            return;
        }
        let body: Vec<_> = self.current_function_body.to_vec();
        let is_forward_ref = self.current_fn_forward_ref_if_params.contains(name)
            || self.param_used_in_if_with_condition_and_branches(&body, name)
            || self.param_used_in_any_if_condition(&body, name);
        let is_mixed = self.current_fn_mixed_forwarder_params.contains(name) || is_forward_ref;
        if !caller_owned || (!is_forward_ref && !is_mixed) {
            if !self.in_if_condition
                && caller_owned
                && !is_forward_ref
                && !self.current_fn_forward_ref_if_params.is_empty()
                && callee_wants_owned
                && !callee_wants_shared_borrow
                && !coerced.starts_with('&')
            {
                // Do not borrow an owned arg for an owned callee just because a
                // *sibling* param is a forward-ref — that forces a later `.clone()`.
                return;
            }
            if !self.in_if_condition
                && caller_owned
                && callee_wants_shared_borrow
                && !callee_wants_owned
                && !coerced.starts_with('&')
                && !self.callee_call_uses_rust_auto_borrow_for_owned_struct(arg_expr)
            {
                *coerced = format!("&{coerced}");
                return;
            }
            if !self.in_if_condition
                && caller_owned
                && callee_wants_owned
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                let base = coerced.trim_start_matches('&');
                *coerced = if base.ends_with(".clone()") {
                    base.to_string()
                } else {
                    format!("{base}.clone()")
                };
            }
            return;
        }
        if self.in_if_condition && is_forward_ref {
            if self.caller_param_is_copy_pass_by_value(name) {
                return;
            }
            if coerced.ends_with(".clone()") {
                let base = coerced.trim_end_matches(".clone()").trim();
                *coerced = format!("&{base}");
            } else if !coerced.starts_with('&') {
                *coerced = format!("&{coerced}");
            }
            return;
        }
        if self.in_if_condition {
            if callee_wants_owned {
                if let Expression::Identifier { name, .. } = arg_expr {
                    if self.caller_owned_non_copy_formal(name) && !coerced.ends_with(".clone()") {
                        *coerced = format!("{coerced}.clone()");
                    }
                }
            } else if callee_wants_shared_borrow
                && !callee_wants_owned
                && caller_owned
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                *coerced = format!("&{coerced}");
            }
            return;
        }
        if callee_wants_shared_borrow && !callee_wants_owned {
            if !coerced.starts_with('&')
                && !(self.callee_call_uses_rust_auto_borrow_for_owned_struct(arg_expr)
                    && !is_forward_ref)
            {
                if coerced.ends_with(".clone()") {
                    let base = coerced.trim_end_matches(".clone()").trim();
                    *coerced = format!("&{base}");
                } else {
                    *coerced = format!("&{coerced}");
                }
            }
        } else if callee_wants_owned
            && (coerced.starts_with("&mut ")
                || (coerced.starts_with('&') && !coerced.starts_with("&mut ")))
        {
            *coerced =
                crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(coerced);
        }
    }

    /// Strip spurious borrow/clone for pure forwarding delegates at the final call arg.
    pub(crate) fn pure_forwarding_strip_call_arg(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
    ) {
        if !self.current_func_is_pure_forwarding_delegate {
            return;
        }
        let forwarded = match arg_expr {
            Expression::Identifier { name, .. } => self
                .current_function_params
                .iter()
                .any(|p| p.name == *name && p.name != "self"),
            Expression::FieldAccess { object, .. } => {
                crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(object)
            }
            _ => false,
        };
        if !forwarded {
            return;
        }
        if matches!(arg_expr, Expression::Identifier { .. }) {
            if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                *coerced = coerced[1..].to_string();
            }
        }
        if coerced.ends_with(".clone()") {
            *coerced = coerced.trim_end_matches(".clone()").trim().to_string();
        }
    }

    /// Pure-forwarding strip, but keep callee-required borrows (asymmetric facade calls).
    ///
    /// P3.654–657: layered WJ stubs may still report owned `string` for runtime
    /// `crypto`/`regex`/`mime` formals while the scanner baseline is `&str`. Do not
    /// peel a call-site `&` that `runtime_std_param_needs_auto_borrow_resolved` requires.
    pub(crate) fn maybe_pure_forwarding_strip_call_arg(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: Option<&str>,
        arg_index: Option<usize>,
        callee_sig: Option<&crate::analyzer::FunctionSignature>,
    ) {
        if !self.current_func_is_pure_forwarding_delegate {
            return;
        }
        if let (Some(sig), Some(arg_idx)) = (callee_sig, arg_index) {
            let pidx = sig.arg_param_index(arg_idx);
            let runtime_std_needs_borrow = [callee_name, Some(sig.name.as_str())]
                .into_iter()
                .flatten()
                .any(|key| {
                    crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                        &self.signature_registry,
                        key,
                        Some(sig),
                        arg_idx,
                    )
                });
            let callee_needs_borrow = crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                sig, pidx,
            ) || crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, pidx)
                || crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
                    sig, arg_idx,
                )
                || runtime_std_needs_borrow;
            if callee_needs_borrow {
                return;
            }
        }
        // Preregistered owned Rust formals beat stale borrow metadata on the callee sig
        // (`TxnManager::get` → `MemoryEngine::get(key)` not `&key`).
        if let (Some(arg_idx), Expression::Identifier { .. }) = (arg_index, arg_expr) {
            let simple = callee_sig
                .and_then(|s| s.name.rsplit("::").next())
                .unwrap_or("");
            if let Some(formals) = [callee_sig.map(|s| s.name.as_str()), Some(simple)]
                .iter()
                .filter_map(|k| *k)
                .find_map(|key| self.preregistered_free_function_emitted_params.get(key))
                .or_else(|| self.preregistered_free_function_emitted_params.get(simple))
            {
                if formals.get(arg_idx).is_some_and(|f| {
                    !f.contains(": &") && !f.contains(": &mut ") && !f.contains(": &'a ")
                }) {
                    self.pure_forwarding_strip_call_arg(coerced, arg_expr);
                    return;
                }
            }
        }
        // Single-expression owned-formal delegates (TxnManager::seed_write) must not keep
        // stale registry `&` from callee body analysis (MemoryEngine::seed_write key.bytes.len()).
        self.pure_forwarding_strip_call_arg(coerced, arg_expr);
    }

    /// Wrap bare function identifiers when callee params are borrowed but the call site
    /// passes owned values (e.g. `serve(handle)` → `serve(|req| handle(&req))`).
    pub(crate) fn maybe_wrap_fn_pointer_callback_bridge(
        &self,
        arg: &Expression<'ast>,
        arg_str: &str,
    ) -> String {
        let Expression::Identifier { name, .. } = arg else {
            return arg_str.to_string();
        };
        let is_local_variable = self.local_var_types.contains_key(name.as_str())
            || self.match_arm_bindings.contains(name.as_str())
            || self.inferred_borrowed_params.contains(name.as_str())
            || self.inferred_mut_borrowed_params.contains(name.as_str())
            || self.current_function_params.iter().any(|p| p.name == *name)
            || self
                .local_variable_scopes
                .iter()
                .any(|scope| scope.contains(name.as_str()));
        if is_local_variable {
            return arg_str.to_string();
        }
        let Some(func_sig) = self.signature_registry.get_signature(name) else {
            return arg_str.to_string();
        };
        if func_sig.has_self_receiver || func_sig.is_extern {
            return arg_str.to_string();
        }
        let has_borrowed: Vec<usize> = func_sig
            .param_ownership
            .iter()
            .enumerate()
            .filter(|(_, o)| matches!(o, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed))
            .map(|(idx, _)| idx)
            .collect();
        if has_borrowed.is_empty() {
            return arg_str.to_string();
        }
        let n = func_sig.param_ownership.len();
        let wrapper: Vec<String> = (0..n).map(|j| format!("__cb{j}")).collect();
        let call: Vec<String> = (0..n)
            .map(|j| match func_sig.param_ownership[j] {
                OwnershipMode::MutBorrowed => format!("&mut __cb{j}"),
                OwnershipMode::Borrowed => format!("&__cb{j}"),
                _ => format!("__cb{j}"),
            })
            .collect();
        format!("|{}| {}({})", wrapper.join(", "), name, call.join(", "))
    }
}
