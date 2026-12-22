//! Plain `string` formals at a call site: owned consumer or borrowed text.

use super::method_for_receiver::is_type_qualified_associated_call;
use super::param_ownership::{
    formal_is_plain_windjammer_string, static_impl_text_borrows_at_call_site,
};
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

/// Plain WJ `string` formals that move into an owned text return (not forward-only borrow pipelines).
pub(crate) fn plain_string_owned_consumer_at_call_site(
    sig: &FunctionSignature,
    idx: usize,
) -> bool {
    let arg_index = if sig.has_self_receiver {
        idx.saturating_sub(1)
    } else {
        idx
    };
    if !formal_is_plain_windjammer_string(sig, idx)
        && !crate::ir::formal_predicates::formal_is_plain_windjammer_string_for_call_arg(
            sig, arg_index,
        )
    {
        return false;
    }
    // Codegen-confirmed `&str` / shared-ref emission beats bare WJ `string` formals
    // (`ArrowColumnarBatch::sql_exec` / `Batch::sql_exec` demotion).
    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, idx) {
        return false;
    }
    if sig
        .forwarding_borrow_params
        .as_ref()
        .and_then(|flags| flags.get(idx))
        .copied()
        .unwrap_or(false)
    {
        return false;
    }
    // Analyzer Borrowed/MutBorrowed on a plain `string` formal is a readonly/`&str`
    // contract unless emission flags say otherwise (handled above).
    if matches!(
        sig.param_ownership.get(idx),
        Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
    ) {
        return false;
    }
    if sig.return_type.as_ref().is_some_and(|t| {
        matches!(t, Type::String)
            || matches!(t, Type::Custom(name) if name == "string")
            || crate::codegen::rust::types::is_windjammer_text_type(t)
    }) {
        // Read-only params in `format!`-style builders (`temp_path(name) -> string`) stay
        // `&str` even when the function returns owned text — only moved/owned params are
        // owned consumers (`normalize_value(raw) -> string { raw }`).
        return matches!(
            sig.param_ownership.get(idx),
            Some(OwnershipMode::Owned) | None
        );
    }
    // Same-file / sparse registry stubs may omit return_type while the WJ formal
    // is still an owned `string` consumer (normalize_value(raw) after starts_with).
    // Require Owned (or missing ownership) — never treat Borrowed demotions as owned.
    matches!(
        sig.param_ownership.get(idx),
        Some(OwnershipMode::Owned) | None
    ) && sig
        .formal_param_type(idx)
        .is_some_and(|t| matches!(t, Type::String))
}

/// E0053: plain `string` trait/item formals are owned `String` at call sites even when body
/// analysis converged `param_types` to `Reference(str)` and/or stale `param_ownership`.
pub fn normalize_owned_string_formal_for_call_site(sig: &mut FunctionSignature) {
    for idx in 0..sig.param_ownership.len() {
        if sig.has_self_receiver && idx == 0 {
            continue;
        }

        if static_impl_text_borrows_at_call_site(sig, idx) {
            continue;
        }

        // Codegen refresh recorded an emitted shared-ref formal — keep converged borrow.
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.get(idx).copied().unwrap_or(false))
            && !plain_string_owned_consumer_at_call_site(sig, idx)
        {
            continue;
        }

        // Instance impl/type methods with body-inferred borrow: keep &str (skip upgrade).
        if is_type_qualified_associated_call(&sig.name)
            && sig
                .param_types
                .get(idx)
                .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
            && matches!(
                sig.param_ownership.get(idx),
                Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
            )
            && !formal_is_plain_windjammer_string(sig, idx)
        {
            continue;
        }
        if is_type_qualified_associated_call(&sig.name)
            && sig
                .param_types
                .get(idx)
                .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
            && matches!(sig.param_ownership.get(idx), Some(OwnershipMode::Owned))
        {
            continue;
        }

        // Body-inferred borrow on plain `string` formals stays `&str` at call sites
        // (read-only impl helpers, passthrough wrappers). Trait impls force `Owned` in
        // analyzer merge when the trait item declares plain `string` (E0053).
        if formal_is_plain_windjammer_string(sig, idx)
            && matches!(
                sig.param_ownership.get(idx),
                Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
            )
            && !plain_string_owned_consumer_at_call_site(sig, idx)
        {
            continue;
        }

        let formal_plain_string = formal_is_plain_windjammer_string(sig, idx);

        let owned_string_contract = formal_plain_string
            || matches!(sig.param_ownership.get(idx), Some(OwnershipMode::Owned))
                && sig.param_types.get(idx).is_some_and(|t| {
                    matches!(t, Type::String)
                        || matches!(
                            t,
                            Type::Reference(inner)
                                if crate::codegen::rust::types::is_windjammer_text_type(inner)
                        )
                });

        if !owned_string_contract {
            continue;
        }

        if let Some(slot) = sig.param_ownership.get_mut(idx) {
            *slot = OwnershipMode::Owned;
        }
        if let Some(t) = sig.param_types.get_mut(idx) {
            if matches!(
                t,
                Type::Reference(inner)
                    if crate::codegen::rust::types::is_windjammer_text_type(inner)
            ) {
                *t = Type::String;
            }
        }
        if plain_string_owned_consumer_at_call_site(sig, idx) {
            if let Some(ref mut flags) = sig.emitted_rust_ref_params {
                if idx < flags.len() {
                    flags[idx] = false;
                }
            }
        }
        if formal_plain_string {
            continue;
        }
        if sig.formal_param_types.len() <= idx {
            sig.formal_param_types.resize(idx + 1, Type::String);
        } else if crate::codegen::rust::types::is_windjammer_text_type(&sig.formal_param_types[idx])
        {
            sig.formal_param_types[idx] = Type::String;
        }
    }
}

pub fn finalize_call_site_signature(mut sig: FunctionSignature) -> FunctionSignature {
    if !sig.has_self_receiver && sig.has_self_receiver_slot() {
        sig.has_self_receiver = true;
    }
    align_sig_with_emitted_rust_ref_params(&mut sig);
    normalize_owned_string_formal_for_call_site(&mut sig);
    sig
}

/// When codegen refresh recorded emitted Rust formals, align stale converged
/// `Reference(T)` metadata with the actual generated definition.
fn align_sig_with_emitted_rust_ref_params(sig: &mut FunctionSignature) {
    let Some(ref flags) = sig.emitted_rust_ref_params else {
        return;
    };
    for idx in 0..flags.len() {
        if sig.has_self_receiver && idx == 0 {
            continue;
        }
        if flags.get(idx).copied() != Some(false) {
            continue;
        }
        // Bare-pass multipass demotion records MutBorrowed + `MutableReference(T)` with
        // `emitted_rust_ref_params[idx] == false` (false = not shared `&T`). Do not peel
        // back to owned Custom.
        if sig
            .param_types
            .get(idx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
            && matches!(
                sig.param_ownership.get(idx),
                Some(OwnershipMode::MutBorrowed)
            )
        {
            continue;
        }
        // Body-converged / promoted borrow metadata beats stale engine emitted-owned flags,
        // except when the WJ formal is bare Custom (including Copy aggregates like Lsn) —
        // those always emit owned formals. Non-Copy demotions to `&T` set
        // `emitted_rust_ref_params[idx] == true` instead of false.
        if matches!(
            sig.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        ) {
            let bare_custom_owned_emit = sig.formal_param_type(idx).is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                matches!(bare, Type::Custom(_))
                    && !crate::codegen::rust::types::is_windjammer_text_type(bare)
            }) || sig.formal_param_types.get(idx).is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                matches!(bare, Type::Custom(_))
                    && !crate::codegen::rust::types::is_windjammer_text_type(bare)
            });
            let copy_aggregate_owned_emit = sig.formal_param_type(idx).is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
                    && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                    && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
            });
            if !bare_custom_owned_emit && !copy_aggregate_owned_emit {
                continue;
            }
        }
        let owned_formal = sig.formal_param_type(idx).map(|t| match t {
            Type::Reference(inner) | Type::MutableReference(inner) => *inner.clone(),
            other => other.clone(),
        });
        let Some(formal) = owned_formal else {
            // Sparse metadata (library multipass export): emitted-owned still peels stale
            // body-converged `Reference(T)` wraps on the param slot.
            if let Some(t) = sig.param_types.get(idx) {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => {
                        inner.as_ref().clone()
                    }
                    other => other.clone(),
                };
                if idx < sig.param_types.len() {
                    sig.param_types[idx] = bare;
                }
                if idx < sig.param_ownership.len() {
                    sig.param_ownership[idx] = OwnershipMode::Owned;
                }
            }
            continue;
        };
        if idx < sig.param_types.len() {
            sig.param_types[idx] = formal.clone();
        }
        if idx < sig.param_ownership.len() {
            sig.param_ownership[idx] = OwnershipMode::Owned;
        }
    }
}
