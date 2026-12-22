//! Owned text parameters declared by a trait, applied to the resolved signature.

use super::param_ownership::formal_is_plain_windjammer_string;
use crate::analyzer::{FunctionSignature, OwnershipMode, SignatureRegistry};
use crate::parser::Type;

/// Trait item `string` (or analyzer-polluted `&str` on a trait key) is owned `String`.
fn trait_declares_owned_text_param(sig: &FunctionSignature, idx: usize) -> bool {
    if formal_is_plain_windjammer_string(sig, idx) {
        return true;
    }
    let Some(t) = sig
        .formal_param_type(idx)
        .or_else(|| sig.param_types.get(idx))
    else {
        return false;
    };
    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
        || crate::codegen::rust::types::is_windjammer_text_type(t)
        || matches!(
            t,
            Type::Reference(inner) | Type::MutableReference(inner)
                if crate::codegen::rust::types::is_windjammer_text_type(inner)
        )
}

/// When an impl method body converged `string` to `&str`, restore trait declaration owned
/// `String` call-site contracts from the global registry (port traits / E0053).
///
/// Only matches keys that are known trait definitions (registered via `trait_method_keys`).
/// This prevents unrelated impl methods with the same name from incorrectly colliding
/// (e.g. `Registry::register` must not affect `ComponentRegistry::register`).
/// True when any trait definition in `global` declares an owned plain `string` at `arg_index`
/// for instance method `method` (port-trait E0053 keep-owned at call sites).
pub(in crate::codegen::rust) fn trait_definition_sigs_for_method(
    registry: &SignatureRegistry,
    method: &str,
) -> Vec<(String, FunctionSignature)> {
    // P3.622: only walk `trait_method_keys` (typically tens of keys). Scanning every
    // registry signature + `is_trait_method_key` per method call is O(|sigs|) and
    // hung a large multi-crate project multipass (~12GB / 45m in `memcmp` on trait-key checks).
    // Only the keys naming `method` are collected (in key order), never a sorted copy of every trait key
    // per call: this runs per call site and per impl method, so that copy made codegen quadratic.
    let mut out = Vec::new();
    for tk in registry.trait_method_keys_for_method(method) {
        if let Some(sig) = registry.get_signature(&tk).cloned() {
            out.push((tk, sig));
        }
    }
    out
}

pub(crate) fn global_trait_owned_plain_string_arg(
    global: &SignatureRegistry,
    method: &str,
    arg_index: usize,
) -> bool {
    for (_key, trait_sig) in trait_definition_sigs_for_method(global, method) {
        if !trait_sig.has_self_receiver {
            continue;
        }
        let pidx = trait_sig.arg_param_index(arg_index);
        if trait_declares_owned_text_param(&trait_sig, pidx) {
            return true;
        }
    }
    false
}

pub(crate) fn apply_trait_owned_string_call_site_contracts(
    global: &SignatureRegistry,
    method: &str,
    sig: &mut FunctionSignature,
) {
    // Trait owned-string call-site contracts apply to instance methods only (port traits /
    // E0053). Static associated methods (`Squad::new`, `BuildFingerprint::collect_wj_files`)
    // keep body-converged `&str` — global declaration stubs must not downgrade them; nor do inherent homonyms.
    if !sig.has_self_receiver || global.is_inherent_method_of(method, sig) {
        return;
    }
    let trait_sigs = trait_definition_sigs_for_method(global, method);
    apply_trait_owned_string_contracts_from(global, &trait_sigs, sig);
}

/// [`apply_trait_owned_string_call_site_contracts`] with the trait definitions of the method given.
pub(in crate::codegen::rust) fn apply_trait_owned_string_contracts_from(
    global: &SignatureRegistry,
    trait_sigs: &[(String, FunctionSignature)],
    sig: &mut FunctionSignature,
) {
    if !sig.has_self_receiver {
        return;
    }
    for (key, trait_sig) in trait_sigs {
        let (key, trait_sig) = (key.as_str(), trait_sig);
        if key == sig.name || !sig.may_implement(trait_sig) {
            continue;
        }
        for idx in 0..sig.param_ownership.len() {
            if sig.has_self_receiver && idx == 0 {
                continue;
            }
            // E0053: an impl declares text where its trait does (another trait's same-named method may not).
            if !trait_declares_owned_text_param(trait_sig, idx)
                || !trait_declares_owned_text_param(sig, idx)
            {
                continue;
            }
            // For trait definitions, the formal `string` type determines the contract
            // (Owned String). Body analysis may have overwritten param_ownership to
            // Borrowed, but the trait declaration is the source of truth.
            if !global.is_trait_method_key(key)
                && !matches!(
                    trait_sig.param_ownership.get(idx),
                    Some(OwnershipMode::Owned)
                )
            {
                continue;
            }
            let impl_converged_borrow = sig.param_types.get(idx).is_some_and(|ty| {
                crate::codegen::rust::string_utilities::param_is_rust_str_ref(ty)
                    || (matches!(ty, Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(inner))
                        && matches!(sig.param_ownership.get(idx), Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)))
            });
            let ownership_stale_borrow =
                sig.param_ownership.get(idx) == Some(&OwnershipMode::Borrowed);
            if !impl_converged_borrow && !ownership_stale_borrow {
                continue;
            }
            if let Some(t) = sig.param_types.get_mut(idx) {
                *t = Type::String;
            }
            if let Some(o) = sig.param_ownership.get_mut(idx) {
                *o = OwnershipMode::Owned;
            }
            if sig.formal_param_types.len() <= idx {
                sig.formal_param_types.resize(idx + 1, Type::String);
            } else {
                sig.formal_param_types[idx] = Type::String;
            }
            // Impl body may have preregistered `emitted_rust_ref_params[idx]=true` from
            // readonly `&str` convergence — trait owned `string` wins at call sites.
            let flag_len = sig.param_ownership.len();
            if sig.emitted_rust_ref_params.is_none() {
                sig.emitted_rust_ref_params = Some(vec![false; flag_len]);
            }
            if let Some(flags) = sig.emitted_rust_ref_params.as_mut() {
                if flags.len() < flag_len {
                    flags.resize(flag_len, false);
                }
                flags[idx] = false;
            }
        }
    }
}
