//! A user function and a runtime std function with the same bare name: which signature a call uses.

use super::emitted_owned_contract::{
    emitted_owned_arg_contract, method_registry_reflects_emitted_owned,
};
use super::param_shapes::signature_param_shapes_compatible;
use super::refresh_ranking::{mut_borrow_emission_beats, shared_ref_emission_beats};
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

/// Local bare user free-fn with owned WJ `string` formals beats a borrowed stdlib/runtime
/// homonym at call sites (`join` vs `strings::join`).
pub(super) fn local_owned_wj_string_api_beats_borrowed_homonym(
    local: &FunctionSignature,
    resolved: &FunctionSignature,
) -> bool {
    if signature_is_wj_std_stub_or_runtime_qualified(local) {
        return false;
    }
    let resolved_borrowed = (0..resolved.param_ownership.len())
        .any(|idx| crate::ir::emission_contract::callee_emits_shared_rust_ref_param(resolved, idx));
    if !resolved_borrowed {
        return false;
    }
    // Distinct payload shapes (`(string, string)` vs `(Vec, str)`) are different APIs
    // even when the stdlib sig is stored under the bare key `join`.
    if !signature_param_shapes_compatible(local, resolved) {
        return (0..local.param_ownership.len()).any(|idx| {
            if local.has_self_receiver && idx == 0 {
                return false;
            }
            matches!(local.param_ownership.get(idx), Some(OwnershipMode::Owned))
                || emitted_owned_arg_contract(local, idx)
                || local
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(idx))
                    .copied()
                    == Some(false)
        });
    }
    // Defining-module bare-pass demotion (`sf1_cli::run_parquet_load` with shared-ref
    // flags) must not lose to an importer stub that still looks like a WJ string API
    // (`Type::String` formals + stale `emitted=false`). Stdlib homonyms (`strings::join`)
    // stay challengers so local `join(base: string, relative: string)` still wins.
    if !signature_is_wj_std_stub_or_runtime_qualified(resolved)
        && shared_ref_emission_beats(resolved, local)
    {
        return false;
    }
    (0..local.param_ownership.len()).any(|idx| {
        if local.has_self_receiver && idx == 0 {
            return false;
        }
        let plain =
            crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                local, idx,
            ) || local.param_types.get(idx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && crate::codegen::rust::types::is_windjammer_text_type(t)
            });
        if !plain {
            return false;
        }
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(local, idx) {
            return false;
        }
        matches!(local.param_ownership.get(idx), Some(OwnershipMode::Owned))
            || emitted_owned_arg_contract(local, idx)
            || local
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(idx))
                .copied()
                == Some(false)
    })
}

/// Bare same-module user API beats runtime-std homonym at call sites
/// (`join_path` vs `path::join_path`, `join` vs `strings::join`).
pub(crate) fn local_user_fn_beats_runtime_std_homonym(
    local: &crate::analyzer::SignatureRegistry,
    callee_name: &str,
    resolved: FunctionSignature,
) -> FunctionSignature {
    if callee_name.contains("::") {
        return resolved;
    }
    let Some(local_sig) = local.get_signature(callee_name) else {
        return resolved;
    };
    if (local_sig.has_self_receiver && !resolved.has_self_receiver)
        || (local_sig.formal_param_types.is_empty() && local_sig.param_types.is_empty())
    {
        // a bare-key method is no homonym of a free fn
        return resolved;
    }
    if signature_is_wj_std_stub_or_runtime_qualified(local_sig) {
        return resolved;
    }
    if local_owned_wj_string_api_beats_borrowed_homonym(local_sig, &resolved) {
        return local_sig.clone();
    }
    let resolved_shared = (0..resolved.param_ownership.len()).any(|idx| {
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&resolved, idx)
    });
    let resolved_mut = (0..resolved.param_ownership.len()).any(|idx| {
        matches!(
            resolved.param_ownership.get(idx),
            Some(OwnershipMode::MutBorrowed)
        ) && resolved
            .param_types
            .get(idx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
    });
    if !resolved_shared && !resolved_mut {
        // Analyzer import-alias stubs (`qs_get: string, string` Owned) must not
        // replace a path-dep recovered ABI already on the local overlay
        // (`wj_querystring::get`, `emitted[1]=true`).
        if shared_ref_emission_beats(local_sig, &resolved)
            || mut_borrow_emission_beats(local_sig, &resolved)
        {
            return local_sig.clone();
        }
        return resolved;
    }
    if resolved.name != local_sig.name {
        // Cross-module bare imports (`run_parquet_load` in sf1_cli_clone) must see the
        // defining module's bare-pass demotion (`sf1_cli::run_parquet_load` with
        // `emitted_rust_ref_params`). Do not swap in the importer stub — but still let
        // local user APIs beat runtime-std homonyms (`join` vs `strings::join`).
        if !signature_is_wj_std_stub_or_runtime_qualified(&resolved)
            && (shared_ref_emission_beats(&resolved, local_sig)
                || mut_borrow_emission_beats(&resolved, local_sig))
        {
            return resolved;
        }
        return local_sig.clone();
    }
    // Same bare name (`join`): a stdlib/runtime homonym stored as `join` must not
    // beat the same-file user API. Defining-module demotion vs importer stub is
    // the non-stdlib path below (parquet).
    if signature_is_wj_std_stub_or_runtime_qualified(&resolved)
        && !signature_is_wj_std_stub_or_runtime_qualified(local_sig)
    {
        return local_sig.clone();
    }
    // Same bare name: defining-module codegen refresh beats importer stubs.
    if shared_ref_emission_beats(&resolved, local_sig)
        || mut_borrow_emission_beats(&resolved, local_sig)
    {
        return resolved;
    }
    if method_registry_reflects_emitted_owned(local_sig) {
        return local_sig.clone();
    }
    resolved
}

/// User `join(string, string)` owned slot vs runtime `strings::join(Vec, &str)`.
///
/// Distinct APIs that share a bare name must not inherit the stdlib slot's `&str`
/// borrow when the local user formal emits owned `String`.
pub(crate) fn user_owned_slot_beats_stdlib_homonym(
    user: &FunctionSignature,
    other: &FunctionSignature,
    arg_index: usize,
) -> bool {
    if signature_is_wj_std_stub_or_runtime_qualified(user) {
        return false;
    }
    if !signature_is_wj_std_stub_or_runtime_qualified(other) {
        return false;
    }
    if signature_param_shapes_compatible(user, other) {
        return false;
    }
    let pidx = user.arg_param_index(arg_index);
    emitted_owned_arg_contract(user, pidx)
        || user
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(false)
        || (matches!(user.param_ownership.get(pidx), Some(OwnershipMode::Owned))
            && crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                user, pidx,
            ))
}

/// Prefer defining-module refresh with shared-ref emission (`&str`, `&Vec`, …) over a
/// stale call-site stub lacking `emitted_rust_ref_params` confirmation (regression-049).
pub(crate) fn signature_is_wj_std_stub_or_runtime_qualified(sig: &FunctionSignature) -> bool {
    if sig.formal_param_types.is_empty() {
        // Live same-file user free fns often fill `param_types` before `formal_param_types`
        // (wj-url `join` vs `strings::join` homonym). Non-empty bare user shape is not a stub.
        if !sig.param_types.is_empty()
            && !crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(&sig.name)
        {
            return false;
        }
        return true;
    }
    crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(&sig.name)
}
