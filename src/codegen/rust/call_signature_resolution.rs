//! Unified call signature resolution.
//!
//! Every call expression in the compiler resolves its callee signature through
//! this single module. Resolution follows a strict precedence chain with NO
//! bare unqualified lookups (the root cause of the int-cast collision bug).

pub(crate) use super::signature_promotion::{
    best_method_signature_for_receiver, best_method_signature_for_receiver_in_module,
    body_borrow_must_not_replace_owned_copy_formal, body_borrow_must_not_replace_owned_formal_stub,
    effective_user_arg_count, has_stale_owned_non_copy_params, param_type_is_owned_non_text,
    pick_best_resolved_signature, prefer_converged_over_stub, signature_is_declaration_stub_like,
};
pub(crate) use super::trait_owned_string_write_back::{
    trait_owned_string_write_back_is_noop, write_back_trait_owned_string_to_impls,
};
use crate::analyzer::{FunctionSignature, SignatureRegistry};
use method_for_receiver::try_receiver_qualified;
use registry_keys::best_module_qualified_suffix_match;
use std::collections::HashMap;

mod method_for_receiver;
mod owned_string_formals;
mod param_ownership;
mod registry_keys;
mod trait_owned_string;

pub(crate) use method_for_receiver::validate_arg_count;
pub use method_for_receiver::{
    accept_method_resolution_for_receiver, arg_count_validated_matches_receiver,
    is_type_qualified_associated_call, resolve_method_for_call_site,
    resolve_method_for_call_site_in_module,
};
pub(crate) use owned_string_formals::plain_string_owned_consumer_at_call_site;
pub use owned_string_formals::{
    finalize_call_site_signature, normalize_owned_string_formal_for_call_site,
};
pub use param_ownership::{
    callee_user_arg_expects_mut_borrow, effective_param_ownership,
    effective_param_ownership_for_arg, effective_param_ownership_for_method_arg,
    param_type_is_mutable_raw_pointer,
};
pub(crate) use param_ownership::{
    formal_is_plain_windjammer_string, formal_is_plain_windjammer_string_for_call_arg,
    formal_type_honors_converged_borrow, static_impl_text_borrows_at_call_site,
};
pub(crate) use registry_keys::{
    best_suffix_match_for_caller, codegen_refresh_lookup_keys, has_ownership_collision_for_call,
    import_alias_registry_lookup_key, is_external_module_qualified_call,
    is_lowercase_user_module_qualified_call, module_path_affinity,
    ownership_collision_blocks_autoborrow, qualified_callee_skips_bare_homonym_lookup,
    signature_matches_resolved_callee, strip_collision_blocked_call_site_coercions,
};
pub(super) use trait_owned_string::apply_trait_owned_string_contracts_from;
pub(crate) use trait_owned_string::{
    apply_trait_owned_string_call_site_contracts, global_trait_owned_plain_string_arg,
};

#[derive(Debug, Clone)]
pub struct ResolvedSignature {
    pub sig: FunctionSignature,
    pub qualified_key: String,
    pub resolution_method: ResolutionMethod,
    pub has_collision: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionMethod {
    /// `"Vec::push"` matched directly in the registry.
    ExactQualified,
    /// Receiver type provided context: `"{ReceiverType}::{method}"`.
    ReceiverQualified,
    /// Module alias resolved: `"gpu::fn"` → `"gpu_safe::fn"`.
    ModuleAlias,
    /// Progressive qualification: `"a::b::fn"` → tried `"b::fn"`.
    ProgressiveQualified,
    /// Suffix match with arg-count validation (last resort for registry).
    ArgCountValidated,
    /// Converged signature from codegen method registry (`method_signatures_by_type`).
    MethodRegistry,
}

pub fn resolve_call_signature(
    registry: &SignatureRegistry,
    func_name: &str,
    receiver_type: Option<&str>,
    arg_count: usize,
    module_aliases: &HashMap<String, String>,
    import_fn_aliases: &HashMap<String, String>,
    caller_module: Option<&str>,
) -> Option<ResolvedSignature> {
    if !func_name.contains("::") {
        if let Some(qualified) = import_fn_aliases.get(func_name) {
            if let Some(sig) = registry.get_signature(qualified) {
                if validate_arg_count(sig, arg_count) {
                    return Some(ResolvedSignature {
                        sig: sig.clone(),
                        qualified_key: qualified.clone(),
                        resolution_method: ResolutionMethod::ModuleAlias,
                        has_collision: registry.has_collision(func_name),
                    });
                }
            }
        }
    }

    // Step 1: Exact key match (handles already-qualified names like "Vec::push").
    if let Some(sig) = registry.get_signature(func_name) {
        if validate_arg_count(sig, arg_count) {
            let stub_like = signature_is_declaration_stub_like(sig);
            if !stub_like {
                if let Some(pos) = func_name.rfind("::") {
                    let qualifier = &func_name[..pos];
                    if qualifier
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_uppercase())
                    {
                        let suffix = format!("::{}", func_name);
                        if let Some((better_key, better_sig)) = best_module_qualified_suffix_match(
                            registry,
                            &suffix,
                            arg_count,
                            caller_module,
                        ) {
                            let exact_affinity = caller_module
                                .map(|m| module_path_affinity(m, func_name))
                                .unwrap_or(0);
                            let better_affinity = caller_module
                                .map(|m| module_path_affinity(m, &better_key))
                                .unwrap_or(0);
                            if better_affinity > exact_affinity
                                || (better_affinity == exact_affinity
                                    && better_key.len() > func_name.len())
                            {
                                return Some(ResolvedSignature {
                                    sig: better_sig,
                                    qualified_key: better_key,
                                    resolution_method: ResolutionMethod::ReceiverQualified,
                                    has_collision: registry.has_collision(func_name),
                                });
                            }
                        }
                    }
                }
                return Some(ResolvedSignature {
                    sig: sig.clone(),
                    qualified_key: func_name.to_string(),
                    resolution_method: ResolutionMethod::ExactQualified,
                    has_collision: registry.has_collision(func_name),
                });
            }
            // Declaration stub with all-Owned params — fall through to module alias /
            // progressive qualification so converged keys (e.g. engine::scene::set_if) win.
        }
        // Key exists but arg count is wrong (often a stale declaration stub).
        // Fall through: module-qualified keys from library multipass may hold the
        // converged signature under a longer prefix (e.g. `foo::Type::method`).
    }

    // Step 2: Receiver-qualified — try `"{receiver_type}::{method}"`.
    let method_part = func_name.rsplit("::").next().unwrap_or(func_name);
    if let Some(recv) = receiver_type {
        if let Some(resolved) = try_receiver_qualified(registry, method_part, recv, arg_count) {
            return Some(resolved);
        }
    }

    // Step 3: Identifier-as-qualifier — for `Emitter::new`, the identifier "Emitter"
    // may be in the func_name even when receiver_type is None or different.
    if let Some(pos) = func_name.rfind("::") {
        let qualifier = &func_name[..pos];

        // Step 3a: Direct qualified name already tried in step 1.
        // Try base-type stripping (e.g., "Vec<i32>::push" → "Vec::push").
        let base_qualifier = qualifier.split('<').next().unwrap_or(qualifier);
        if base_qualifier != qualifier {
            let base_key = format!("{}::{}", base_qualifier, method_part);
            if let Some(sig) = registry.get_signature(&base_key) {
                if validate_arg_count(sig, arg_count) {
                    let has_collision = registry.has_collision(&base_key);
                    return Some(ResolvedSignature {
                        sig: sig.clone(),
                        qualified_key: base_key,
                        resolution_method: ResolutionMethod::ExactQualified,
                        has_collision,
                    });
                }
            }
        }

        // Step 4: Module alias resolution.
        if let Some(original_module) = module_aliases.get(qualifier) {
            let resolved_name = format!("{}::{}", original_module, method_part);
            if let Some(sig) = registry.get_signature(&resolved_name) {
                if validate_arg_count(sig, arg_count) {
                    let has_collision = registry.has_collision(&resolved_name);
                    return Some(ResolvedSignature {
                        sig: sig.clone(),
                        qualified_key: resolved_name,
                        resolution_method: ResolutionMethod::ModuleAlias,
                        has_collision,
                    });
                }
            }
        }

        // Step 5: Progressive qualification for module paths.
        // For `a::b::method`, try `b::method`.
        let parts: Vec<&str> = func_name.split("::").collect();
        if parts.len() > 2 {
            for start in (1..parts.len().saturating_sub(1)).rev() {
                let candidate = parts[start..].join("::");
                if let Some(sig) = registry.get_signature(&candidate) {
                    if validate_arg_count(sig, arg_count) {
                        let has_collision = registry.has_collision(&candidate);
                        return Some(ResolvedSignature {
                            sig: sig.clone(),
                            qualified_key: candidate,
                            resolution_method: ResolutionMethod::ProgressiveQualified,
                            has_collision,
                        });
                    }
                }
            }
        }
    }

    // Step 5b: Collision-aware module-qualified search.
    // When the direct key (e.g., "Ability::activate") has a collision and wrong arg
    // count, search for module-qualified registrations (e.g.,
    // "combat_abilities::Ability::activate") that have the correct arg count.
    // The library multipass registers these longer keys for disambiguation.
    if func_name.contains("::") && registry.has_collision(func_name) {
        let suffix = format!("::{}", func_name);
        for (key, sig) in registry.signatures_matching_suffix(&suffix) {
            if key != func_name && validate_arg_count(sig, arg_count) {
                return Some(ResolvedSignature {
                    sig: sig.clone(),
                    qualified_key: key.to_string(),
                    resolution_method: ResolutionMethod::ProgressiveQualified,
                    has_collision: true,
                });
            }
        }
    }

    // Step 5c: Type-qualified suffix search for static calls like `VoxelScene::new(64)`.
    // Stale metadata often registers a bare `VoxelScene::new` with the wrong arity (0 params
    // for the builder-pattern type). The real `quick_start::voxel_scene::VoxelScene::new(i32)`
    // lives under a longer module path — find it before the homonym `::new` arg-count sweep.
    if let Some(pos) = func_name.rfind("::") {
        let qualifier = &func_name[..pos];
        if qualifier
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        {
            let suffix = format!("::{}", func_name);
            if let Some((key, sig)) =
                best_module_qualified_suffix_match(registry, &suffix, arg_count, caller_module)
            {
                return Some(ResolvedSignature {
                    sig,
                    qualified_key: key,
                    resolution_method: ResolutionMethod::ReceiverQualified,
                    has_collision: registry.has_collision(func_name),
                });
            }
        }
    }

    // Step 6: Arg-count-validated match for qualified calls.
    // Type-qualified static calls (`Foo::new`) must not match unrelated homonyms
    // (`Emitter::new`) from the stdlib baseline registry.
    if func_name.contains("::") {
        if let Some(pos) = func_name.rfind("::") {
            let qualifier = &func_name[..pos];
            if qualifier
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
            {
                if let Some(sig) =
                    registry.find_method_on_receiver_type(qualifier, method_part, arg_count)
                {
                    let qualified_key = format!("{qualifier}::{method_part}");
                    return Some(ResolvedSignature {
                        sig: sig.clone(),
                        qualified_key,
                        resolution_method: ResolutionMethod::ArgCountValidated,
                        has_collision: registry.has_collision(method_part),
                    });
                }
                return None;
            }
        }
        // Module-qualified lowercase calls (draw::draw_text): only accept
        // signatures from the SAME module. Falling back to an unrelated
        // module's homonym (rendering_api::draw_text) would apply wrong
        // ownership metadata.
        if let Some(pos) = func_name.rfind("::") {
            let module_qualifier = &func_name[..pos];
            if module_qualifier
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase())
            {
                let module_suffix = format!("{}::", module_qualifier);
                if let Some(sig) =
                    registry.find_signature_by_name_and_arg_count(method_part, arg_count)
                {
                    let qualified_key = registry
                        .signatures
                        .iter()
                        .find(|(_, v)| std::ptr::eq(*v, sig))
                        .map(|(k, _)| k.clone())
                        .unwrap_or_else(|| method_part.to_string());
                    if qualified_key.contains(&module_suffix) || qualified_key == func_name {
                        return Some(ResolvedSignature {
                            sig: sig.clone(),
                            qualified_key,
                            resolution_method: ResolutionMethod::ArgCountValidated,
                            has_collision: registry.has_collision(method_part),
                        });
                    }
                }
                // No match from the same module — don't fall back to a different module.
            } else if let Some(sig) =
                registry.find_signature_by_name_and_arg_count(method_part, arg_count)
            {
                let qualified_key = registry
                    .signatures
                    .iter()
                    .find(|(_, v)| std::ptr::eq(*v, sig))
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| method_part.to_string());
                return Some(ResolvedSignature {
                    sig: sig.clone(),
                    qualified_key,
                    resolution_method: ResolutionMethod::ArgCountValidated,
                    has_collision: registry.has_collision(method_part),
                });
            }
        }
    }

    // Step 7: Bare unqualified name with collision — try arg-count disambiguation.
    // For imported free functions like `check_collision(a, b)`, the registry may have
    // multiple entries (e.g., `collision2d::check_collision` with 2 args and
    // `Tilemap::check_collision` with 4 args). Find the one matching our arg count
    // but only for non-self-receiver entries (free functions, not methods).
    if !func_name.contains("::") {
        let suffix = format!("::{}", func_name);
        for (key, sig) in registry.signatures_matching_suffix(&suffix) {
            if !sig.has_self_receiver && validate_arg_count(sig, arg_count) {
                return Some(ResolvedSignature {
                    sig: sig.clone(),
                    qualified_key: key.to_string(),
                    resolution_method: ResolutionMethod::ArgCountValidated,
                    has_collision: true,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod codegen_tests;
#[cfg(test)]
mod tests;
