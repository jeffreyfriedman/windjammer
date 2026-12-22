//! Ownership a call site gives each argument, from the resolved signature.

use super::method_for_receiver::is_type_qualified_associated_call;
use super::param_type_is_owned_non_text;
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

/// Whether a formal type should honor a body-converged borrow.
pub(crate) fn formal_type_honors_converged_borrow(formal_ty: &Type) -> bool {
    match formal_ty {
        Type::Parameterized(base, _) => {
            crate::type_classification::is_stdlib_wrapper_type_base(base)
        }
        Type::String => true,
        Type::Custom(name) if name == "string" => true,
        Type::Custom(name)
            if crate::codegen::rust::type_analysis_pure::is_known_copy_type(name) =>
        {
            false
        }
        Type::Custom(_) => true,
        _ => !crate::codegen::rust::type_analysis_pure::is_copy_type(formal_ty),
    }
}

pub(crate) fn formal_is_plain_windjammer_string(sig: &FunctionSignature, param_idx: usize) -> bool {
    crate::ir::formal_predicates::formal_is_plain_windjammer_string(sig, param_idx)
}

/// Like [`formal_is_plain_windjammer_string`] but for a call-site argument index (accounts for `self`).
///
/// Method metadata sometimes stores `formal_param_types` without a `self` slot while
/// `arg_param_index` still offsets by `self_receiver_slot_count()` — check both layouts.
pub(crate) fn formal_is_plain_windjammer_string_for_call_arg(
    sig: &FunctionSignature,
    arg_index: usize,
) -> bool {
    crate::ir::formal_predicates::formal_is_plain_windjammer_string_for_call_arg(sig, arg_index)
}

/// Determine effective ownership for a parameter at a call site.
///
/// Resolution precedence:
/// 1. Static impl text borrows (body-converged `&str`)
/// 2. Trait instance owned string contracts
/// 3. Explicit `Reference`/`MutableReference` in param_types
/// 4. Body-converged text borrows
/// 5. Plain windjammer string formals
/// 6. Owned non-text struct formals
/// 7. Stored param_ownership fallback
pub fn effective_param_ownership(sig: &FunctionSignature, param_idx: usize) -> OwnershipMode {
    if crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
        sig, param_idx,
    ) {
        return OwnershipMode::Owned;
    }

    // Emitted Rust formal is owned (`deps: AppDeps` / `mut deps: AppDeps`) — call sites
    // must pass by value even when analyzer still marks MutBorrowed (Copy aggregates after
    // `.len()` + field method; reverse_journal_entry / codegen_mut_owned_param_moved).
    if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx) {
        return OwnershipMode::Owned;
    }

    if let Some(converged_ty) = sig.param_types.get(param_idx) {
        if crate::codegen::rust::string_utilities::param_is_rust_str_ref(converged_ty) {
            let trait_owned_string = sig.has_self_receiver
                && param_idx > 0
                && formal_is_plain_windjammer_string(sig, param_idx)
                && is_type_qualified_associated_call(&sig.name)
                && sig
                    .formal_param_type(param_idx)
                    .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
                && matches!(
                    sig.param_ownership.get(param_idx),
                    Some(OwnershipMode::Owned)
                );
            if !trait_owned_string {
                return OwnershipMode::Borrowed;
            }
        }
        match converged_ty {
            Type::Reference(inner)
                if !crate::codegen::rust::types::is_windjammer_text_type(inner) =>
            {
                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) {
                    return OwnershipMode::Owned;
                }
                if sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(param_idx))
                    .copied()
                    == Some(false)
                {
                    return OwnershipMode::Owned;
                }
                // Stale `Reference(T)` when codegen emitted bare owned formal (`other: Lsn`).
                if let Some(formal) = sig.formal_param_type(param_idx) {
                    if !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                        && formal == inner.as_ref()
                        && (matches!(
                            sig.param_ownership.get(param_idx),
                            Some(OwnershipMode::Owned)
                        ) || (crate::codegen::rust::type_analysis_pure::is_copy_type(formal)
                            || matches!(
                                formal,
                                Type::Custom(name)
                                    if crate::type_classification::is_known_copy_aggregate(name)
                            ))
                            && !crate::type_classification::is_copy_pass_by_value_formal(formal))
                    {
                        return OwnershipMode::Owned;
                    }
                }
                return OwnershipMode::Borrowed;
            }
            Type::MutableReference(inner)
                if !crate::codegen::rust::types::is_windjammer_text_type(inner) =>
            {
                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) {
                    return OwnershipMode::Owned;
                }
                // Stale analyzer MutableReference on Copy aggregates (AppDeps) that emit as
                // owned `mut deps: AppDeps` — call sites must pass by value.
                // Do NOT treat bare non-Copy Custom (`Grid`) as owned: source formals stay
                // `Grid` while converged `param_types` is `MutableReference` + MutBorrowed,
                // and call sites must emit `&mut self.grid` (cross-file passthrough).
                if let Some(formal) = sig.formal_param_type(param_idx) {
                    let bare = match formal {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    let is_copy_aggregate =
                        crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
                            && !crate::type_classification::is_copy_pass_by_value_formal(bare);
                    if is_copy_aggregate
                        && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                        && !matches!(
                            sig.param_ownership.get(param_idx),
                            Some(OwnershipMode::MutBorrowed)
                        )
                    {
                        return OwnershipMode::Owned;
                    }
                }
                return OwnershipMode::MutBorrowed;
            }
            _ => {}
        }
    }

    // Rule 0: formal_params trump stale converged params (text types only).
    // Non-text Reference/MutableReference convergence is authoritative above.
    if let Some(formal_ty) = sig.formal_param_type(param_idx) {
        if !matches!(formal_ty, Type::Reference(_) | Type::MutableReference(_)) {
            if let Some(converged_ty) = sig.param_types.get(param_idx) {
                if matches!(converged_ty, Type::Reference(_) | Type::MutableReference(_))
                    && crate::codegen::rust::types::is_windjammer_text_type(formal_ty)
                {
                    if crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                            sig, param_idx,
                        ) {
                            return OwnershipMode::Owned;
                        }
                    return sig
                        .param_ownership
                        .get(param_idx)
                        .copied()
                        .unwrap_or(OwnershipMode::Owned);
                }
            }
        }
    }

    if static_impl_text_borrows_at_call_site(sig, param_idx) {
        return OwnershipMode::Borrowed;
    }

    // Instance methods: owned String for plain `string` formals unless
    // the formal type itself is a reference. Body-converged `&str` and stale
    // Borrowed metadata must not downgrade call sites — generated Rust defs
    // use owned `String` for trait port methods (E0053 / E0308).
    if sig.has_self_receiver
        && param_idx > 0
        && formal_is_plain_windjammer_string(sig, param_idx)
        && is_type_qualified_associated_call(&sig.name)
        && sig
            .formal_param_type(param_idx)
            .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
    {
        return OwnershipMode::Owned;
    }

    // Converged &str or Reference(text) in param_types with matching ownership.
    if sig
        .param_types
        .get(param_idx)
        .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
        && !crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
            sig, param_idx,
        )
    {
        return OwnershipMode::Borrowed;
    }

    if let Some(ty) = sig.param_types.get(param_idx) {
        let ownership_borrowed = matches!(
            sig.param_ownership.get(param_idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        );
        if ownership_borrowed {
            if crate::codegen::rust::string_utilities::param_is_rust_str_ref(ty)
                && !crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                    sig, param_idx,
                )
            {
                return OwnershipMode::Borrowed;
            }
            if matches!(ty, Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(inner))
                && !crate::codegen::rust::call_site_borrow::plain_string_formal_passes_owned_at_call_site(
                    sig, param_idx,
                )
            {
                return OwnershipMode::Borrowed;
            }
        }
        match ty {
            Type::Reference(inner) => {
                if sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(param_idx))
                    .copied()
                    == Some(false)
                {
                    return OwnershipMode::Owned;
                }
                if let Some(formal) = sig.formal_param_type(param_idx) {
                    if !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                        && formal == inner.as_ref()
                        && matches!(
                            sig.param_ownership.get(param_idx),
                            Some(OwnershipMode::Owned)
                        )
                    {
                        return OwnershipMode::Owned;
                    }
                }
                return OwnershipMode::Borrowed;
            }
            Type::MutableReference(_) => return OwnershipMode::MutBorrowed,
            _ => {}
        }
    }

    // Plain `string` formals: honor body-inferred borrow only after codegen confirms `&str`.
    if formal_is_plain_windjammer_string(sig, param_idx) {
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.get(param_idx).copied() == Some(false))
        {
            return OwnershipMode::Owned;
        }
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx) {
            return OwnershipMode::Borrowed;
        }
        if sig.emitted_rust_ref_params.is_none() {
            return OwnershipMode::Owned;
        }
        if matches!(
            sig.param_ownership.get(param_idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        ) {
            return sig.param_ownership[param_idx];
        }
        return OwnershipMode::Owned;
    }

    // Owned string contract: param_types is String or Reference(text) with Owned ownership.
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Owned)
    ) && sig.param_types.get(param_idx).is_some_and(|t| {
        matches!(t, Type::String)
            || matches!(t, Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(inner))
    }) {
        return OwnershipMode::Owned;
    }

    // Bare owned non-text formal: type-qualified methods pass by value.
    if param_type_is_owned_non_text(sig, param_idx)
        && sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
    {
        // Body-converged borrow on bare non-Copy formals (Map keys, mutating lookups)
        // must beat the default type-qualified owned pass-by-value rule — even when
        // param_types stayed bare `Custom(T)` without a Reference wrap (multipass engine
        // metadata promotion: QuestManager::is_quest_active id: Borrowed QuestId).
        if let Some(own) = sig.param_ownership.get(param_idx) {
            if matches!(own, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed) {
                if let Some(formal_ty) = sig.formal_param_type(param_idx) {
                    if formal_type_honors_converged_borrow(formal_ty) {
                        if matches!(own, OwnershipMode::MutBorrowed)
                            && crate::codegen::rust::type_analysis_pure::is_copy_type(formal_ty)
                        {
                            // Copy scalars and Copy aggregates that emit `&mut T`
                            // (`player: &mut PlayerState`) need MutBorrowed at call sites.
                            // Only demote to owned when codegen recorded an owned formal
                            // (AppDeps / regression-060) via emitted_owned_arg_contract.
                            if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                sig, param_idx,
                            ) {
                                return OwnershipMode::Owned;
                            }
                            return OwnershipMode::MutBorrowed;
                        }
                        if matches!(own, OwnershipMode::Borrowed) {
                            return OwnershipMode::Borrowed;
                        }
                    }
                }
            }
        }
        if is_type_qualified_associated_call(&sig.name) {
            return OwnershipMode::Owned;
        }
        if let Some(own) = sig.param_ownership.get(param_idx) {
            if matches!(own, OwnershipMode::MutBorrowed) {
                // Emitted owned formal wins over stale MutBorrowed (Copy aggregates
                // that stay `mut deps: AppDeps`). When MutBorrowed is genuine
                // (`player: &mut PlayerState`), emitted_owned_arg_contract is false.
                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    sig, param_idx,
                ) {
                    return OwnershipMode::Owned;
                }
                return OwnershipMode::MutBorrowed;
            }
            if matches!(own, OwnershipMode::Borrowed) {
                if let Some(formal_ty) = sig.formal_param_type(param_idx) {
                    if formal_type_honors_converged_borrow(formal_ty) {
                        return *own;
                    }
                }
            }
        }
        return OwnershipMode::Owned;
    }

    sig.param_ownership
        .get(param_idx)
        .copied()
        .unwrap_or(OwnershipMode::Owned)
}

pub fn effective_param_ownership_for_arg(
    sig: &FunctionSignature,
    arg_index: usize,
) -> OwnershipMode {
    let idx = sig.arg_param_index(arg_index);
    effective_param_ownership(sig, idx)
}

/// Whether a formal type is `*mut T` (FFI out-param / mutable raw pointer).
pub fn param_type_is_mutable_raw_pointer(ty: &Type) -> bool {
    matches!(ty, Type::RawPointer { mutable: true, .. })
}

/// Whether resolved callee metadata expects `&mut T` for a user argument index.
pub fn callee_user_arg_expects_mut_borrow(sig: &FunctionSignature, user_arg_index: usize) -> bool {
    let pidx = sig.arg_param_index(user_arg_index);
    if sig
        .param_types
        .get(pidx)
        .or_else(|| sig.formal_param_type(pidx))
        .is_some_and(param_type_is_mutable_raw_pointer)
    {
        return true;
    }
    if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
        return false;
    }
    if crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(sig, pidx) {
        return false;
    }
    // Copy aggregates that emit owned formals (`mut deps: AppDeps`) must not ask for
    // `&mut` at call sites. Copy aggregates that emit `&mut T` (`player: &mut PlayerState`)
    // keep MutBorrowed / MutableReference metadata — still ask for `&mut`.
    if let Some(formal) = sig.formal_param_type(pidx) {
        let bare = match formal {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        let copy_aggregate = crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
            && !crate::type_classification::is_copy_pass_by_value_formal(bare)
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_));
        if copy_aggregate
            && !matches!(
                sig.param_ownership.get(pidx),
                Some(OwnershipMode::MutBorrowed)
            )
            && !matches!(sig.param_types.get(pidx), Some(Type::MutableReference(_)))
        {
            return false;
        }
    }
    matches!(sig.param_types.get(pidx), Some(Type::MutableReference(_)))
        || matches!(
            effective_param_ownership_for_arg(sig, user_arg_index),
            OwnershipMode::MutBorrowed,
        )
}

/// Static impl methods borrow at call sites when body analysis converged the param
/// to `&str` in param_types or Borrowed text in param_ownership.
pub(crate) fn static_impl_text_borrows_at_call_site(
    sig: &FunctionSignature,
    param_idx: usize,
) -> bool {
    if !is_type_qualified_associated_call(&sig.name) || sig.has_self_receiver {
        return false;
    }
    if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
        sig, param_idx,
    ) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx)
    {
        return false;
    }
    // Body-converged &str — only when codegen/analyzer confirmed shared-ref emission.
    // Stale `Reference(str)` on owned plain-WJ static factories must not force call-site borrow.
    if sig
        .param_types
        .get(param_idx)
        .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
        && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx)
    {
        return true;
    }
    // Body-inferred Borrowed on text type
    matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
    ) && sig
        .param_types
        .get(param_idx)
        .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
}

/// Like [`effective_param_ownership_for_arg`] but for method calls.
pub fn effective_param_ownership_for_method_arg(
    sig: &FunctionSignature,
    arg_index: usize,
    _receiver_type: Option<&str>,
) -> OwnershipMode {
    let idx = sig.arg_param_index(arg_index);
    effective_param_ownership(sig, idx)
}
