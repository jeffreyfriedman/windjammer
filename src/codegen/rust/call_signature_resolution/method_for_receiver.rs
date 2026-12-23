//! Resolution of a method call by receiver, and whether a resolved method fits the receiver.

use super::owned_string_formals::finalize_call_site_signature;
use super::registry_keys::module_path_affinity;
use super::trait_owned_string::apply_trait_owned_string_call_site_contracts;
use super::{
    best_method_signature_for_receiver, best_method_signature_for_receiver_in_module,
    body_borrow_must_not_replace_owned_formal_stub, effective_user_arg_count,
    pick_best_resolved_signature,
};
use super::{ResolutionMethod, ResolvedSignature};
use crate::analyzer::{FunctionSignature, SignatureRegistry};

/// Single entry point for `ReceiverType::method` call-site signature resolution.
///
/// Combines `best_method_signature_for_receiver` on local and global registries,
/// applies `pick_best_resolved_signature`, and filters body-inferred borrows that
/// must not replace owned formal stubs (MannequinMesh::generate pattern).
pub fn resolve_method_for_call_site(
    local: &SignatureRegistry,
    global: Option<&SignatureRegistry>,
    receiver_type: &str,
    method: &str,
    arg_count: usize,
) -> Option<ResolvedSignature> {
    resolve_method_for_call_site_in_module(local, global, receiver_type, method, arg_count, None)
}

/// Like [`resolve_method_for_call_site`], but prefers signatures whose module path
// matches the caller (`audio::audio_mixer::AudioChannel::new` vs
/// `audio::mixer::AudioChannel::new(name: string)`).
pub fn resolve_method_for_call_site_in_module(
    local: &SignatureRegistry,
    global: Option<&SignatureRegistry>,
    receiver_type: &str,
    method: &str,
    arg_count: usize,
    caller_module: Option<&str>,
) -> Option<ResolvedSignature> {
    let to_resolved = |registry: &SignatureRegistry| -> Option<ResolvedSignature> {
        best_method_signature_for_receiver_in_module(
            registry,
            receiver_type,
            method,
            arg_count,
            caller_module,
        )
        .map(|(qualified_key, sig)| {
            let collision_key = format!("{receiver_type}::{method}");
            ResolvedSignature {
                sig,
                qualified_key,
                resolution_method: ResolutionMethod::ReceiverQualified,
                has_collision: registry.has_collision(&collision_key),
            }
        })
    };

    let local_resolved = to_resolved(local);
    let global_resolved = global.and_then(to_resolved);
    let local_resolved_for_refresh = local_resolved.clone();
    let global_resolved_for_refresh = global_resolved.clone();

    let (local_filtered, global_filtered) = match (&local_resolved, &global_resolved) {
        (Some(l), Some(g)) => {
            let mut l_out = local_resolved.clone();
            let mut g_out = global_resolved.clone();
            if body_borrow_must_not_replace_owned_formal_stub(&g.sig, &l.sig) {
                l_out = None;
            }
            if body_borrow_must_not_replace_owned_formal_stub(&l.sig, &g.sig) {
                g_out = None;
            }
            // pick_best prefers local by default; when sibling leaf-name
            // homonyms exist, higher caller-module affinity must win (bare
            // `AudioChannel::new` affinity 0 vs `audio::audio_mixer::…` affinity 200).
            if let Some(caller) = caller_module {
                if let (Some(lr), Some(gr)) = (&l_out, &g_out) {
                    let la = module_path_affinity(caller, &lr.qualified_key);
                    let ga = module_path_affinity(caller, &gr.qualified_key);
                    if ga > la {
                        l_out = None;
                    } else if la > ga {
                        g_out = None;
                    }
                }
            }
            (l_out, g_out)
        }
        _ => (local_resolved, global_resolved),
    };

    let codegen_refresh_source = global_filtered
        .clone()
        .or_else(|| global_resolved_for_refresh.clone())
        .filter(|r| r.sig.emitted_rust_ref_params.is_some())
        .or_else(|| {
            local_filtered
                .clone()
                .or_else(|| local_resolved_for_refresh.clone())
                .filter(|r| r.sig.emitted_rust_ref_params.is_some())
        });

    pick_best_resolved_signature(local_filtered, global_filtered).map(|mut resolved| {
        let qualified = format!("{receiver_type}::{method}");
        // Merge defining-module shared-ref refresh even when the importer already has
        // stale `emitted_rust_ref_params = Some([false, …])` (hexagonal App::handle path).
        let should_merge_refresh = |from: &FunctionSignature| {
            resolved.sig.emitted_rust_ref_params.is_none()
                || crate::codegen::rust::signature_promotion::shared_ref_emission_beats(
                    from, &resolved.sig,
                )
        };
        if let Some(alt) = &codegen_refresh_source {
            if should_merge_refresh(&alt.sig) {
                crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                    &mut resolved.sig,
                    &alt.sig,
                );
            }
        } else if let Some(g) = global {
            // Defining-module refresh may only sit on the exact qualified key when
            // suffix/homonym resolution picked a stale body-converged borrow stub
            // (builder `Column` → `Table` owned column/row forward).
            if let Some(refreshed) = g.get_signature(&qualified) {
                if refreshed.emitted_rust_ref_params.is_some() && should_merge_refresh(refreshed)
                {
                    crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                        &mut resolved.sig,
                        refreshed,
                    );
                }
            } else if let Some((_, refreshed)) =
                crate::codegen::rust::signature_promotion::best_method_signature_for_receiver_in_module(
                    g,
                    receiver_type,
                    method,
                    arg_count,
                    caller_module,
                )
            {
                // Bare `Type::method` may have been filtered; module-qualified
                // defining-module meta still carries `emitted_rust_ref_params`.
                if refreshed.emitted_rust_ref_params.is_some() && should_merge_refresh(&refreshed)
                {
                    crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                        &mut resolved.sig,
                        &refreshed,
                    );
                }
            }
        }
        apply_trait_owned_string_call_site_contracts(local, method, &mut resolved.sig);
        if let Some(g) = global {
            apply_trait_owned_string_call_site_contracts(g, method, &mut resolved.sig);
        }
        resolved.sig = finalize_call_site_signature(resolved.sig);
        resolved
    })
}

/// Try receiver-type-qualified lookup with base-type stripping.
pub(super) fn try_receiver_qualified(
    registry: &SignatureRegistry,
    method: &str,
    receiver_type: &str,
    arg_count: usize,
) -> Option<ResolvedSignature> {
    let base = receiver_type.split('<').next().unwrap_or(receiver_type);
    if let Some((qualified_key, sig)) =
        best_method_signature_for_receiver(registry, base, method, arg_count)
    {
        let has_collision = registry.has_collision(&qualified_key);
        return Some(ResolvedSignature {
            sig,
            qualified_key,
            resolution_method: ResolutionMethod::ReceiverQualified,
            has_collision,
        });
    }

    if base != receiver_type {
        if let Some((qualified_key, sig)) =
            best_method_signature_for_receiver(registry, receiver_type, method, arg_count)
        {
            let has_collision = registry.has_collision(&qualified_key);
            return Some(ResolvedSignature {
                sig,
                qualified_key,
                resolution_method: ResolutionMethod::ReceiverQualified,
                has_collision,
            });
        }
    }

    None
}

/// Validate that a signature's expected argument count matches the call site.
pub(crate) fn validate_arg_count(sig: &FunctionSignature, call_arg_count: usize) -> bool {
    let expected = effective_user_arg_count(sig);
    expected == call_arg_count
}

/// `MannequinMesh::generate`, `Vec::push` — not `foo::bar` module paths.
pub fn is_type_qualified_associated_call(func_name: &str) -> bool {
    let Some((type_part, _method)) = func_name.rsplit_once("::") else {
        return false;
    };
    type_part
        .rsplit("::")
        .next()
        .is_some_and(|leaf| leaf.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
}

/// Whether an arg-count-validated resolution is safe for a known receiver type.
pub fn arg_count_validated_matches_receiver(
    qualified_key: &str,
    receiver_type: &str,
    method: &str,
) -> bool {
    let exact = format!("{receiver_type}::{method}");
    if qualified_key == exact {
        return true;
    }
    qualified_key.ends_with(&format!("::{exact}"))
}

/// Accept a resolved signature for method-call lowering on `receiver_type`.
pub fn accept_method_resolution_for_receiver(
    resolved: &ResolvedSignature,
    receiver_type: &str,
    method: &str,
) -> bool {
    match resolved.resolution_method {
        ResolutionMethod::ArgCountValidated => {
            arg_count_validated_matches_receiver(&resolved.qualified_key, receiver_type, method)
        }
        _ => true,
    }
}
