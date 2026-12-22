//! Restore owned formals: forwarded to an owned callee, or a public API over a non-`Copy` type.

use super::callee_binding_probe::{
    callee_pub_owned_formal_skip_bare_pass, find_function_body_for_registry_key, non_self_param,
};
use super::hard_owned_forwarding::param_forwarded_bare_into_hard_owned_callee;
use super::hint_collection::{is_copy_formal_name, is_vec_container_type};
use super::param_usage::param_stored_in_struct_literal;
use super::{HardOwnedCache, ProgramLookup};
use crate::analyzer::{FunctionSignature, OwnershipMode, SignatureRegistry};
use crate::parser::{FunctionDecl, Item, Program, Type};

// if a formal is already demoted but its body still forwards the
/// binding bare into an owned callee (typically `extern` FFI), restore Owned.
pub fn restore_owned_formals_forwarded_to_owned_callees(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
) {
    restore_owned_formals_forwarded_to_owned_callees_with_cache(
        registry,
        programs,
        &HardOwnedCache::memoizing(),
    );
}

/// Same as [`restore_owned_formals_forwarded_to_owned_callees`], sharing the memo of the
/// enclosing promote pass.
pub(super) fn restore_owned_formals_forwarded_to_owned_callees_with_cache(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
    cache: &HardOwnedCache,
) {
    let keys: Vec<String> = registry.signatures.keys().cloned().collect();
    for key in keys {
        let Some(sig) = registry.get_signature(&key).cloned() else {
            continue;
        };
        let n = sig.param_ownership.len();
        let mut changed = false;
        let mut new_sig = sig.clone();
        for idx in 0..n {
            if !matches!(
                new_sig.param_ownership.get(idx),
                Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
            ) {
                continue;
            }
            let Some((param_name, body)) = find_function_body_for_registry_key(programs, &key, idx)
            else {
                continue;
            };
            // soft AST-Custom "owned" peers (mutual BT ticks) must not undo
            // analyzer Borrowed — only extern / Vec / consuming-body Custom are hard.
            if !param_forwarded_bare_into_hard_owned_callee(
                body, param_name, registry, programs, cache,
            ) {
                continue;
            }
            new_sig.param_ownership[idx] = OwnershipMode::Owned;
            let bare = new_sig
                .formal_param_types
                .get(idx)
                .cloned()
                .or_else(|| new_sig.param_types.get(idx).cloned());
            if let Some(bare) = bare {
                let owned_ty = match bare {
                    Type::Reference(inner) | Type::MutableReference(inner) => *inner,
                    other => other,
                };
                if new_sig.param_types.len() > idx {
                    new_sig.param_types[idx] = owned_ty.clone();
                }
                if new_sig.formal_param_types.len() > idx {
                    new_sig.formal_param_types[idx] = owned_ty;
                }
            }
            if let Some(ref mut flags) = new_sig.emitted_rust_ref_params {
                if flags.len() > idx {
                    flags[idx] = false;
                }
            }
            changed = true;
        }
        if changed {
            registry.signatures.insert(key.clone(), new_sig.clone());
            if let Some(bare) = key.rsplit("::").next() {
                if bare != key.as_str()
                    && registry
                        .signatures
                        .get(bare)
                        .is_some_and(|s| s.has_self_receiver == new_sig.has_self_receiver)
                {
                    registry.signatures.insert(bare.to_string(), new_sig);
                }
            }
        }
    }
}

/// True when `registry_key`'s final segment equals `name`.
///
/// Never use `registry_key.ends_with("::{simple}")` alone: for `Batch::sql_exec` that
/// predicate is always true, so the first pub `fn` in the crate falsely matches and
// bare-pass restores wipe cross-crate demotion.
pub(super) fn registry_key_simple_name_is(registry_key: &str, name: &str) -> bool {
    registry_key == name
        || registry_key
            .rsplit_once("::")
            .is_some_and(|(_, simple)| simple == name)
}

/// `Type::method` registry keys must not bind to free-function AST items.
pub(super) fn registry_key_is_type_qualified_method(registry_key: &str) -> bool {
    registry_key.rsplit_once("::").is_some_and(|(parent, _)| {
        parent
            .rsplit("::")
            .next()
            .is_some_and(|leaf| leaf.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
    })
}

// associated `Type::new(…)` (no `self`) must restore Owned for
/// owned Custom / payload-stored Vec formals. Instance methods stay demotable.
pub(super) fn associated_pub_owned_custom_formal_should_restore(
    sig: &FunctionSignature,
    programs: &[&Program],
    callee_key: &str,
    param_idx: usize,
    lookup: Option<&ProgramLookup<'_>>,
    formal_ty: &Type,
) -> bool {
    if sig.has_self_receiver {
        return false;
    }
    let is_owned_custom = matches!(formal_ty, Type::Custom(name)
        if !crate::codegen::rust::types::is_windjammer_text_type(formal_ty)
            && !is_copy_formal_name(name, &std::collections::HashSet::new()));
    let is_owned_vec = is_vec_container_type(formal_ty);
    if !is_owned_custom && !is_owned_vec {
        return false;
    }
    let simple = callee_key.rsplit("::").next().unwrap_or(callee_key);
    let parent_leaf = callee_key
        .rsplit_once("::")
        .map(|(p, _)| p.rsplit("::").next().unwrap_or(p))
        .unwrap_or(callee_key);
    let decl = if let Some(lookup) = lookup {
        lookup
            .methods
            .get(&(parent_leaf.to_string(), simple.to_string()))
            .copied()
    } else {
        programs.iter().find_map(|program| {
            program.items.iter().find_map(|item| {
                let Item::Impl { block, .. } = item else {
                    return None;
                };
                if block.type_name != parent_leaf {
                    return None;
                }
                block
                    .functions
                    .iter()
                    .find(|m| m.name == simple)
                    .map(|m| m as &FunctionDecl<'_>)
            })
        })
    };
    let Some(decl) = decl else {
        return false;
    };
    if decl.parameters.iter().any(|p| p.name == "self") {
        return false;
    }
    let Some(param) = non_self_param(&decl.parameters, param_idx) else {
        return false;
    };
    if matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_)) {
        return false;
    }
    // pub associated Custom. Vec stored into a field may be
    // private in WJ (`fn new(data: Vec<u8>)`) while codegen emits `pub`.
    if is_owned_custom {
        return decl.is_pub
            && matches!(&param.type_, Type::Custom(_))
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_);
    }
    is_vec_container_type(&param.type_)
        && param_stored_in_struct_literal(decl.body.as_slice(), param.name.as_str())
}

/// Fallback when no `ProgramLookup` is available. Hot paths must use
/// `ProgramLookup::declares_pub_owned_custom_formal_at` instead (P3.622).
pub(super) fn programs_declare_pub_free_fn_owned_custom_formal_at(
    programs: &[&Program],
    callee_key: &str,
    param_idx: usize,
    copy_types: &std::collections::HashSet<String>,
) -> bool {
    if registry_key_is_type_qualified_method(callee_key) {
        return false;
    }
    programs.iter().any(|program| {
        program.items.iter().any(|item| {
            let Item::Function { decl, .. } = item else {
                return false;
            };
            if !registry_key_simple_name_is(callee_key, &decl.name) {
                return false;
            }
            if !decl.is_pub || decl.parent_type.is_some() {
                return false;
            }
            non_self_param(&decl.parameters, param_idx).is_some_and(|p| {
                matches!(&p.type_, Type::Custom(name)
                    if !crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                        && !is_copy_formal_name(name, copy_types))
            })
        })
    })
}

// `pub fn` module APIs with owned `Vec` / non-Copy `Custom` formals stay
/// owned in the global registry (product decode_startup / live_publishable).
pub fn restore_pub_owned_non_copy_api_formals(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
) {
    restore_pub_owned_non_copy_api_formals_with_cache(
        registry,
        programs,
        &HardOwnedCache::uncached(),
    );
}

pub(super) fn restore_pub_owned_non_copy_api_formals_with_cache(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
    cache: &HardOwnedCache,
) {
    let lookup = ProgramLookup::build(programs);
    let keys: Vec<String> = registry.signatures.keys().cloned().collect();
    for key in keys {
        let Some(sig) = registry.get_signature(&key).cloned() else {
            continue;
        };
        let n = sig.param_ownership.len();
        let mut changed = false;
        let mut new_sig = sig.clone();
        for idx in 0..n {
            // Defining-module / dependency demotion (`emitted_rust_ref_params[idx]=true`)
            // must not be undone by importer-crate bare-pass restores.
            // pub associated owned Custom formals may clear a stale true when
            // codegen will emit owned `T` (VoxelMaterialEditor::new).
            let emitted_shared = new_sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(idx))
                .copied()
                == Some(true);
            let formal_ty = new_sig
                .formal_param_types
                .get(idx)
                .or_else(|| new_sig.param_types.get(idx));
            let associated_owned_restore = emitted_shared
                && formal_ty.is_some_and(|ty| {
                    associated_pub_owned_custom_formal_should_restore(
                        &new_sig,
                        programs,
                        &key,
                        idx,
                        Some(&lookup),
                        ty,
                    )
                });
            if emitted_shared && !associated_owned_restore {
                continue;
            }
            if !callee_pub_owned_formal_skip_bare_pass(
                &new_sig,
                programs,
                registry,
                &key,
                idx,
                Some(&lookup),
                cache,
            ) {
                continue;
            }
            if matches!(new_sig.param_ownership.get(idx), Some(OwnershipMode::Owned))
                && new_sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(idx))
                    .copied()
                    != Some(true)
            {
                continue;
            }
            new_sig.param_ownership[idx] = OwnershipMode::Owned;
            let bare = new_sig
                .formal_param_types
                .get(idx)
                .cloned()
                .or_else(|| new_sig.param_types.get(idx).cloned());
            if let Some(bare) = bare {
                let owned_ty = match bare {
                    Type::Reference(inner) | Type::MutableReference(inner) => *inner,
                    other => other,
                };
                if new_sig.param_types.len() > idx {
                    new_sig.param_types[idx] = owned_ty.clone();
                }
                if new_sig.formal_param_types.len() > idx {
                    new_sig.formal_param_types[idx] = owned_ty;
                }
            }
            if let Some(ref mut flags) = new_sig.emitted_rust_ref_params {
                if flags.len() > idx {
                    flags[idx] = false;
                }
            }
            changed = true;
        }
        if changed {
            registry.signatures.insert(key.clone(), new_sig.clone());
            if let Some(bare) = key.rsplit("::").next() {
                if bare != key.as_str()
                    && registry
                        .signatures
                        .get(bare)
                        .is_some_and(|s| s.has_self_receiver == new_sig.has_self_receiver)
                {
                    registry.signatures.insert(bare.to_string(), new_sig);
                }
            }
        }
    }
}
