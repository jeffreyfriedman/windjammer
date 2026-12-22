//! Signature promotion and convergence: prefer converged global signatures over
//! per-file declaration stubs and body-inferred borrows at call sites and merge time.

use crate::analyzer::{FunctionSignature, SignatureRegistry};
use crate::parser::Type;

mod bare_formals;
mod call_site_resolution;
mod emitted_owned_contract;
mod param_shapes;
mod refresh_merge;
mod refresh_ranking;
mod shared_ref_preference;
mod stdlib_homonyms;
mod stub_convergence;

pub(crate) use bare_formals::{
    bare_formal_is_owned_user_type, bare_formal_is_vec_or_map, wj_ast_bare_owned_non_text_type,
    wj_registry_bare_owned_formal_slot,
};
pub use call_site_resolution::pick_best_resolved_signature;
pub(crate) use call_site_resolution::{
    best_method_signature_for_receiver, best_method_signature_for_receiver_in_module,
    callee_signature_lookup_candidates, refresh_call_site_signature_for_arg,
};
pub(crate) use emitted_owned_contract::{
    codegen_refreshed_beats_analysis_only, emitted_owned_arg_contract,
    emitted_owned_beats_stale_global_borrow, method_registry_reflects_emitted_owned,
    owned_user_refresh_beats_stdlib_shared_ref,
};
pub(crate) use param_shapes::signature_param_shapes_compatible;
pub(crate) use refresh_merge::{
    merge_codegen_refresh_metadata, merge_registry_codegen_refresh_if_present,
};
pub(crate) use refresh_ranking::{
    defining_mixed_owned_emission_beats, defining_text_demotion_beats_owned_string_snapshot,
    mut_borrow_emission_beats, owned_custom_beats_stale_mut_borrow,
    pick_codegen_refreshed_signature, shared_ref_emission_beats,
};
pub(crate) use shared_ref_preference::{
    prefer_shared_ref_signature, prefer_shared_text_ref_signature,
};
pub(crate) use stdlib_homonyms::{
    local_user_fn_beats_runtime_std_homonym, signature_is_wj_std_stub_or_runtime_qualified,
    user_owned_slot_beats_stdlib_homonym,
};
pub(crate) use stub_convergence::{
    body_borrow_must_not_replace_owned_copy_formal, converged_has_reference_params_over_bare,
    existing_has_stronger_shared_ref_contract, global_has_borrowed_text_over_local_owned_stub,
    has_stale_owned_non_copy_params, param_is_stale_engine_owned_stub,
    restore_stdlib_collection_key_contract, signature_is_declaration_stub_like,
    wrap_converged_borrow_param_types,
};
pub use stub_convergence::{
    body_borrow_must_not_replace_owned_formal_stub, prefer_converged_over_stub,
};

fn normalize_signature_param_types(types: &[Type]) -> Vec<Type> {
    types
        .iter()
        .map(|t| match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref().clone(),
            other => other.clone(),
        })
        .collect()
}

/// Pick the first signature that has codegen `emitted_rust_ref_params`, else the first Some.
///
/// Cross-module free calls (`replay_all(self.path)`) must see the defining module's
/// refreshed `&str` formal rather than a caller-side declaration stub.
///
/// When several candidates only have all-false emission flags, prefer the one that
/// records owned emission (`emitted_owned_arg_contract` / Owned ownership) so a stale
/// global Borrowed stub cannot beat a same-module Owned refresh (ReBAC `policy: Policy`).
fn sig_simple_name(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// User-visible argument count for a signature (call-site arity).
pub(crate) fn effective_user_arg_count(sig: &FunctionSignature) -> usize {
    if !sig.param_ownership.is_empty() {
        if sig.has_self_receiver {
            sig.param_ownership.len().saturating_sub(1)
        } else {
            sig.param_ownership.len()
        }
    } else if sig.has_self_receiver {
        sig.param_types.len().saturating_sub(1)
    } else {
        sig.param_types.len()
    }
}

/// True when the resolved signature's formal param type is an owned non-text value (not `&T`).
pub fn param_type_is_owned_non_text(sig: &FunctionSignature, param_idx: usize) -> bool {
    sig.formal_param_type(param_idx).is_some_and(|t| {
        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
            && !crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
            && !crate::codegen::rust::types::is_windjammer_text_type(t)
    })
}

/// Promote overlapping keys from `global` into `local` for Step 4B-b codegen.
///
/// **Must not** insert signatures that exist only in `global`. Call sites already
/// resolve via `CodeGenerator::global_signature_registry` (`Arc`). Copying the full
/// global map (~10k–20k+ keys) into every file's local registry is O(files×sigs)
/// and made full a game engine project rebuilds look hung (multi-second per file).
pub(crate) fn promote_overlapping_global_signatures_into_local(
    local: &mut SignatureRegistry,
    global: &SignatureRegistry,
) {
    for (name, local_sig) in local.signatures.iter_mut() {
        let Some(gsig) = global.signatures.get(name) else {
            continue;
        };
        if owned_custom_beats_stale_mut_borrow(gsig, local_sig)
            || shared_ref_emission_beats(gsig, local_sig)
            || defining_mixed_owned_emission_beats(gsig, local_sig)
            || codegen_refreshed_beats_analysis_only(gsig, local_sig)
        {
            *local_sig = gsig.clone();
        }
    }
}

#[cfg(test)]
#[path = "signature_promotion_tests.rs"]
mod promote_overlapping_tests;

#[cfg(test)]
mod prefer_shared_runtime_tests;

#[cfg(test)]
mod refresh_ranking_tests;
