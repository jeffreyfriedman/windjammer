//! The signature a call site uses: lookup candidates, per-argument refresh and the best match by receiver.

use super::effective_user_arg_count;
use super::emitted_owned_contract::{
    codegen_refreshed_beats_analysis_only, emitted_owned_beats_stale_global_borrow,
    method_registry_reflects_emitted_owned,
};
use super::refresh_ranking::{pick_codegen_refreshed_signature, shared_ref_emission_beats};
use super::shared_ref_preference::prefer_shared_ref_signature;
use super::stdlib_homonyms::{
    local_user_fn_beats_runtime_std_homonym, signature_is_wj_std_stub_or_runtime_qualified,
};
use super::stub_convergence::{
    body_borrow_must_not_replace_owned_formal_stub, converged_has_reference_params_over_bare,
    global_has_borrowed_text_over_local_owned_stub, has_stale_owned_non_copy_params,
    prefer_converged_over_stub, signature_is_declaration_stub_like,
};
use crate::analyzer::{FunctionSignature, OwnershipMode, SignatureRegistry};
use crate::codegen::rust::call_signature_resolution::ResolvedSignature;
use crate::parser::Type;
use std::collections::HashMap;

fn arg_count_matches(sig: &FunctionSignature, call_arg_count: usize) -> bool {
    effective_user_arg_count(sig) == call_arg_count
}

fn count_reference_wrapped_params(sig: &FunctionSignature) -> usize {
    sig.param_types
        .iter()
        .enumerate()
        .filter(|(idx, t)| {
            if sig.has_self_receiver && *idx == 0 {
                return false;
            }
            matches!(t, Type::Reference(_) | Type::MutableReference(_))
        })
        .count()
}

/// True when `global` has body-converged `Reference(str)` where `local` still carries a bare
/// `String` stub for the same parameter (cross-file call sites: world.wj local registry vs
/// component_storage converged global entry).
fn global_has_converged_str_refs_over_local(
    local: &FunctionSignature,
    global: &FunctionSignature,
) -> bool {
    for idx in 0..local
        .param_ownership
        .len()
        .min(global.param_ownership.len())
    {
        if local.has_self_receiver && idx == 0 {
            continue;
        }
        let local_bare_string = local.param_types.get(idx).is_some_and(|t| {
            matches!(t, Type::String)
                || matches!(t, Type::Custom(name) if name == "string" || name == "String")
        });
        let global_str_ref = global
            .param_types
            .get(idx)
            .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref);
        let global_borrowed = matches!(
            global.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed)
        );
        if local_bare_string && global_str_ref && global_borrowed {
            return true;
        }
    }
    false
}

pub(crate) fn skip_runtime_std_fallback_for_local_homonym(
    local: &crate::analyzer::SignatureRegistry,
    callee_name: &str,
) -> bool {
    if callee_name.contains("::") {
        return false;
    }
    local.get_signature(callee_name).is_some_and(|local_sig| {
        (!local_sig.formal_param_types.is_empty() || !local_sig.param_types.is_empty())
            && !signature_is_wj_std_stub_or_runtime_qualified(local_sig)
    })
}

/// Registry lookups for call-site signature refresh.
///
/// Type-qualified associated calls (`ServerResponse::error`) must never consult bare
/// method-name keys (`error`) — free-fn homonyms (`log::error`) poison owned formals.
pub(crate) fn callee_signature_lookup_candidates(
    reg: &crate::analyzer::SignatureRegistry,
    callee_name: &str,
) -> Vec<FunctionSignature> {
    let type_qualified =
        crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
            callee_name,
        );
    let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
    let mut out = Vec::new();
    if let Some(sig) = reg.get_signature(callee_name) {
        out.push(sig.clone());
    }
    if let Some(sig) = reg.lookup_method(callee_name) {
        if out
            .last()
            .is_none_or(|prev| prev.name != sig.name || prev.param_ownership != sig.param_ownership)
        {
            out.push(sig.clone());
        }
    }
    // Exact `crate::fn` is present — do not OR every `get`/`parse` homonym
    // (`wj_querystring::get` vs MutBorrowed `HashMap::get`). Missing qualified
    // keys still fall back to the bare leaf (`helper::fn` without metadata).
    if callee_name.contains("::") && !out.is_empty() {
        return out;
    }
    if !type_qualified
        && !crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
            callee_name,
        )
    {
        for sig in [
            reg.get_signature(simple),
            reg.lookup_method(simple),
            reg.find_unique_signature_ending_with(simple),
        ]
        .into_iter()
        .flatten()
        {
            if out.iter().all(|prev| {
                prev.name != sig.name || prev.param_ownership != sig.param_ownership
            }) {
                out.push(sig.clone());
            }
        }
    }
    out
}

/// Merge defining-module codegen refresh into a resolved call signature for borrow lowering.
///
/// Associated calls (`WalSegment::from_bytes`) and free calls both need the defining
/// module's `emitted_rust_ref_params` — not just the caller's import stub.
pub(crate) fn refresh_call_site_signature_for_arg(
    initial: Option<FunctionSignature>,
    callee_name: &str,
    arg_index: usize,
    global: Option<&crate::analyzer::SignatureRegistry>,
    local: &crate::analyzer::SignatureRegistry,
    import_fn_aliases: &HashMap<String, String>,
) -> Option<FunctionSignature> {
    let (lookup_name, import_alias) =
        crate::codegen::rust::call_signature_resolution::import_alias_registry_lookup_key(
            callee_name,
            import_fn_aliases,
        );
    let lookup_name = lookup_name.as_ref();
    let type_qualified =
        crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
            lookup_name,
        );
    let simple = lookup_name.rsplit("::").next().unwrap_or(lookup_name);
    let pidx = initial
        .as_ref()
        .map(|s| s.arg_param_index(arg_index))
        .unwrap_or(arg_index);
    let mut sig_candidates: Vec<Option<FunctionSignature>> = global
        .map(|g| callee_signature_lookup_candidates(g, lookup_name))
        .unwrap_or_default()
        .into_iter()
        .map(Some)
        .collect();
    sig_candidates.extend(
        callee_signature_lookup_candidates(local, lookup_name)
            .into_iter()
            .map(Some),
    );
    sig_candidates.push(initial.clone());
    let mut refreshed = pick_codegen_refreshed_signature(sig_candidates);
    // WJ `.wj` stubs shadow scanned runtime APIs in `signatures`. Challenge with the
    // runtime baseline (`get_fallback_signature`) so `&str`/`AsRef<str>` beat owned
    // `string` emission for literals (`strings::join`, `contains`, `Connection::query`).
    // Type-qualified calls never challenge bare `error` / `join` homonyms (`log::error`).
    let skip_bare_homonym =
        crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
            lookup_name,
        ) || import_alias;
    let skip_local_homonym_fallback =
        skip_runtime_std_fallback_for_local_homonym(local, lookup_name);
    // Multipass analyzes `std/*.wj` stubs into the crate registry without layering the
    // scanned runtime baseline — always challenge `SignatureRegistry::stdlib()` so
    // `strings::split` / `Connection::query` keep `&str` literal peels.
    let stdlib = crate::analyzer::SignatureRegistry::stdlib();
    let challengers: Vec<Option<&FunctionSignature>> = if type_qualified || skip_bare_homonym {
        vec![
            global.and_then(|g| g.get_signature(lookup_name)),
            if skip_local_homonym_fallback {
                None
            } else {
                global.and_then(|g| g.get_fallback_signature(lookup_name))
            },
            local.get_signature(lookup_name),
            if skip_local_homonym_fallback {
                None
            } else {
                local.get_fallback_signature(lookup_name)
            },
            stdlib.get_signature(lookup_name),
        ]
    } else {
        vec![
            global.and_then(|g| g.get_signature(lookup_name)),
            global.and_then(|g| g.get_signature(simple)),
            global.and_then(|g| g.find_unique_signature_ending_with(simple)),
            if skip_local_homonym_fallback {
                None
            } else {
                global.and_then(|g| g.get_fallback_signature(lookup_name))
            },
            if skip_local_homonym_fallback {
                None
            } else {
                global.and_then(|g| g.get_fallback_signature(simple))
            },
            local.get_signature(lookup_name),
            local.get_signature(simple),
            local.find_unique_signature_ending_with(simple),
            if skip_local_homonym_fallback {
                None
            } else {
                local.get_fallback_signature(lookup_name)
            },
            if skip_local_homonym_fallback {
                None
            } else {
                local.get_fallback_signature(simple)
            },
            if skip_local_homonym_fallback {
                None
            } else {
                stdlib.get_signature(lookup_name)
            },
            if skip_local_homonym_fallback {
                None
            } else {
                stdlib.get_signature(simple)
            },
        ]
    };
    for challenger in challengers {
        refreshed = prefer_shared_ref_signature(refreshed, challenger, pidx);
    }
    let mut out = refreshed.or(initial)?;
    out = local_user_fn_beats_runtime_std_homonym(local, lookup_name, out);
    // Trait owned `string` must win over body-converged `&str` after prefer-shared.
    if let Some(g) = global {
        let method = simple;
        crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
            g, method, &mut out,
        );
        out = crate::codegen::rust::call_signature_resolution::finalize_call_site_signature(out);
    }
    Some(out)
}

/// Prefer converged global signatures over per-file declaration stubs at call sites.
pub fn pick_best_resolved_signature(
    local: Option<ResolvedSignature>,
    global: Option<ResolvedSignature>,
) -> Option<ResolvedSignature> {
    match (local, global) {
        (Some(l), Some(g)) if emitted_owned_beats_stale_global_borrow(&l.sig, &g.sig) => Some(l),
        (Some(l), Some(g)) if emitted_owned_beats_stale_global_borrow(&g.sig, &l.sig) => Some(g),
        (Some(l), Some(g))
            if g.sig.emitted_rust_ref_params.is_some()
                && l.sig.emitted_rust_ref_params.is_none()
                && converged_has_reference_params_over_bare(&l.sig, &g.sig) =>
        {
            Some(g)
        }
        (Some(l), Some(g)) if codegen_refreshed_beats_analysis_only(&g.sig, &l.sig) => Some(g),
        (Some(l), Some(g)) if codegen_refreshed_beats_analysis_only(&l.sig, &g.sig) => Some(l),
        // Defining-module `&str` demotion (`emitted=[…, true, …]`) beats importer stubs
        // that already recorded all-false emission flags (hexagonal adapters vs domain).
        (Some(l), Some(g)) if shared_ref_emission_beats(&g.sig, &l.sig) => Some(g),
        (Some(l), Some(g)) if shared_ref_emission_beats(&l.sig, &g.sig) => Some(l),
        (Some(l), Some(g))
            if converged_has_reference_params_over_bare(&g.sig, &l.sig)
                && method_registry_reflects_emitted_owned(&g.sig) =>
        {
            Some(g)
        }
        (Some(l), Some(g))
            if (prefer_converged_over_stub(&l.sig, &g.sig)
                || global_has_converged_str_refs_over_local(&l.sig, &g.sig)
                || global_has_borrowed_text_over_local_owned_stub(&l.sig, &g.sig)
                || converged_has_reference_params_over_bare(&l.sig, &g.sig))
                && !emitted_owned_beats_stale_global_borrow(&l.sig, &g.sig) =>
        {
            Some(g)
        }
        (Some(l), Some(g))
            if prefer_converged_over_stub(&g.sig, &l.sig)
                || global_has_converged_str_refs_over_local(&g.sig, &l.sig)
                || global_has_borrowed_text_over_local_owned_stub(&g.sig, &l.sig)
                || (converged_has_reference_params_over_bare(&g.sig, &l.sig)
                    && !method_registry_reflects_emitted_owned(&g.sig)
                    && g.sig.emitted_rust_ref_params.is_none()) =>
        {
            Some(l)
        }
        (Some(l), _) => Some(l),
        (None, Some(g)) => Some(g),
        (None, None) => None,
    }
}

/// Pick the best `Type::method` entry for call-site lowering, preferring converged
/// body analysis over stale engine/dependency stubs on the same receiver.
pub(crate) fn best_method_signature_for_receiver(
    registry: &SignatureRegistry,
    receiver_type: &str,
    method: &str,
    arg_count: usize,
) -> Option<(String, FunctionSignature)> {
    best_method_signature_for_receiver_in_module(registry, receiver_type, method, arg_count, None)
}

/// Prefer registry keys whose module path matches `caller_module` when multiple
// types share a leaf name (dual `AudioChannel::new`).
pub(crate) fn best_method_signature_for_receiver_in_module(
    registry: &SignatureRegistry,
    receiver_type: &str,
    method: &str,
    arg_count: usize,
    caller_module: Option<&str>,
) -> Option<(String, FunctionSignature)> {
    let lookup_candidates =
        crate::codegen::rust::stdlib_method_traits::stdlib_receiver_lookup_candidates(
            receiver_type,
        );
    let base = receiver_type.split('<').next().unwrap_or(receiver_type);
    let leaf = base.rsplit("::").next().unwrap_or(base);
    let suffix = format!("::{base}::{method}");
    let leaf_suffix = format!("::{leaf}::{method}");
    let mut best: Option<(String, FunctionSignature, bool, usize)> = None;

    let mut consider = |key: &str, sig: &FunctionSignature| {
        if !arg_count_matches(sig, arg_count) {
            return;
        }
        let affinity = caller_module
            .map(|caller| {
                crate::codegen::rust::call_signature_resolution::module_path_affinity(caller, key)
            })
            .unwrap_or(0);
        if let Some((_, ref best_sig, _, best_affinity)) = best {
            // Caller-module affinity beats cross-file leaf-name homonyms before
            // str-ref / stale-owned heuristics.
            if affinity > best_affinity {
                best = Some((key.to_string(), sig.clone(), false, affinity));
                return;
            }
            if affinity < best_affinity {
                return;
            }
            if body_borrow_must_not_replace_owned_formal_stub(best_sig, sig) {
                return;
            }
            if body_borrow_must_not_replace_owned_formal_stub(sig, best_sig) {
                best = Some((key.to_string(), sig.clone(), false, affinity));
                return;
            }
        }
        let converged =
            !signature_is_declaration_stub_like(sig) && !has_stale_owned_non_copy_params(sig);
        let sig_emitted = method_registry_reflects_emitted_owned(sig);
        let sig_codegen_refreshed = sig.emitted_rust_ref_params.is_some();
        let str_ref_params = sig
            .param_types
            .iter()
            .filter(|t| crate::codegen::rust::string_utilities::param_is_rust_str_ref(t))
            .count();
        let replace = best
            .as_ref()
            .is_none_or(|(_, best_sig, prev_converged, _)| {
                let best_emitted = method_registry_reflects_emitted_owned(best_sig);
                let best_codegen_refreshed = best_sig.emitted_rust_ref_params.is_some();
                if sig_codegen_refreshed && !best_codegen_refreshed {
                    return true;
                }
                if !sig_codegen_refreshed && best_codegen_refreshed {
                    return false;
                }
                if sig_emitted && !best_emitted {
                    return true;
                }
                if !sig_emitted && best_emitted {
                    return false;
                }
                if converged && !prev_converged {
                    return true;
                }
                if !converged && *prev_converged {
                    return false;
                }
                let best_str_refs = best_sig
                    .param_types
                    .iter()
                    .filter(|t| crate::codegen::rust::string_utilities::param_is_rust_str_ref(t))
                    .count();
                if str_ref_params > best_str_refs {
                    return true;
                }
                if str_ref_params < best_str_refs {
                    return false;
                }
                let stale_owned = |s: &FunctionSignature| {
                    s.param_ownership
                        .iter()
                        .enumerate()
                        .filter(|(idx, o)| {
                            matches!(o, OwnershipMode::Owned)
                                && crate::codegen::rust::call_signature_resolution::param_type_is_owned_non_text(
                                    s, *idx,
                                )
                        })
                        .count()
                };
                let sig_stale = stale_owned(sig);
                let best_stale = stale_owned(best_sig);
                if sig_stale < best_stale {
                    return true;
                }
                if sig_stale > best_stale {
                    return false;
                }
                let ref_wraps = count_reference_wrapped_params(sig);
                let best_ref_wraps = count_reference_wrapped_params(best_sig);
                if ref_wraps > best_ref_wraps {
                    return true;
                }
                if ref_wraps < best_ref_wraps {
                    return false;
                }
                if converged == *prev_converged {
                    return key.len() > best.as_ref().unwrap().0.len();
                }
                false
            });
        if replace {
            best = Some((key.to_string(), sig.clone(), converged, affinity));
        }
    };

    for candidate in &lookup_candidates {
        let exact = format!("{candidate}::{method}");
        if let Some(sig) = registry.get_signature(&exact) {
            consider(&exact, sig);
        }
    }
    // Indexed by bare method name — O(matching keys), not O(registry size).
    // Full-map suffix scans blow RSS/time on engine builds (80k+ signatures).
    if let Some(keys) = registry.method_keys_for(method) {
        for key in keys {
            if key.ends_with(&suffix) || key.ends_with(&leaf_suffix) {
                if let Some(sig) = registry.get_signature(key) {
                    consider(key, sig);
                }
            }
        }
    }

    best.map(|(key, sig, _, _)| (key, sig))
}
