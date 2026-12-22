//! Declaration stubs against converged signatures: which one a merge keeps, and stale owned slots.

use super::{normalize_signature_param_types, param_type_is_owned_non_text};
use crate::analyzer::{FunctionSignature, OwnershipMode, SignatureRegistry};
use crate::parser::Type;

/// Phase-3 mirror: when ownership converged to Borrowed/MutBorrowed but `param_types`
/// stayed bare `T` (engine metadata / IR sync), wrap for call-site lowering.
pub(crate) fn wrap_converged_borrow_param_types(sig: &mut FunctionSignature) {
    for idx in 0..sig.param_ownership.len() {
        if sig.has_self_receiver && idx == 0 {
            continue;
        }
        let Some(ty) = sig.param_types.get(idx).cloned() else {
            continue;
        };
        if matches!(ty, Type::Reference(_) | Type::MutableReference(_)) {
            continue;
        }
        if crate::codegen::rust::string_utilities::param_is_rust_str_ref(&ty)
            || crate::codegen::rust::types::is_windjammer_text_type(&ty)
        {
            continue;
        }
        // Readonly Copy aggregates stay by-value (`through: Lsn`). MutBorrowed Copy
        // (`apply_rotation(t: Transform)` → `t: &mut Transform`) must still wrap.
        if crate::codegen::rust::type_analysis_pure::is_copy_type(&ty)
            && !matches!(
                sig.param_ownership.get(idx),
                Some(OwnershipMode::MutBorrowed)
            )
        {
            continue;
        }
        match sig.param_ownership.get(idx) {
            Some(OwnershipMode::Borrowed) => {
                sig.param_types[idx] = Type::Reference(Box::new(ty));
            }
            Some(OwnershipMode::MutBorrowed) => {
                sig.param_types[idx] = Type::MutableReference(Box::new(ty));
            }
            _ => {}
        }
    }
}

/// Stale engine/dependency metadata where ownership and param types disagree.
///
/// Examples:
/// - `QuestManager::is_quest_active(self, id: QuestId)` stub marks `id` Owned while impl uses `&QuestId`
/// - Borrowed/MutBorrowed ownership with bare `Custom(T)` instead of `Reference(T)`
///
/// **Not** stale: static helpers that truly consume a param (`MannequinMesh::generate(config: MannequinConfig)`).
pub(crate) fn has_stale_owned_non_copy_params(sig: &FunctionSignature) -> bool {
    sig.param_ownership.iter().enumerate().any(|(idx, own)| {
        if sig.has_self_receiver && idx == 0 {
            return false;
        }
        let Some(ty) = sig.param_types.get(idx) else {
            return false;
        };
        let bare_non_copy = param_type_is_owned_non_text(sig, idx)
            && !matches!(ty, Type::Reference(_) | Type::MutableReference(_))
            && !crate::codegen::rust::method_call_analyzer::MethodCallAnalyzer::is_copy_type_annotation_pub(
                ty,
            );
        if sig.emitted_rust_ref_params.as_ref().and_then(|flags| flags.get(idx).copied())
            == Some(true)
        {
            return false;
        }
        match own {
            // Body-converged borrow (Map keys, etc.) is valid even when param_types
            // still show bare `Custom(T)` without `Reference(T)` wrapper.
            OwnershipMode::Borrowed => false,
            // MutBorrowed is a genuine inference from mutation analysis, not a stale
            // stub artifact — never treat it as stale.
            OwnershipMode::MutBorrowed => false,
            // Method args after `self` marked Owned with bare non-Copy struct type are
            // stale engine/dependency stubs until codegen refresh. Mixed Borrowed+Owned
            // signatures still carry stale Owned slots (engine metadata: Borrowed self +
            // Owned QuestId while the defining module converged to `&QuestId`). Marking
            // those Owned slots stale lets call sites prefer the global converged signature.
            // Real payload-store Owned params (Value on MemoryEngine::put) refresh via
            // codegen `emitted_rust_ref_params[idx] == false` (early return above).
            OwnershipMode::Owned => {
                // Sibling demoted shared-ref slots (dependency metadata) mean this Owned
                // Custom is a real payload formal, not a stale engine stub.
                if sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .is_some_and(|flags| flags.iter().any(|&f| f))
                {
                    false
                } else {
                    sig.has_self_receiver && idx > 0 && bare_non_copy
                }
            }
        }
    })
}

/// Per-param slice of [`has_stale_owned_non_copy_params`]: engine/dependency stubs that
/// mark a method arg after `self` as Owned bare Custom without codegen refresh.
pub(crate) fn param_is_stale_engine_owned_stub(sig: &FunctionSignature, param_idx: usize) -> bool {
    if sig.has_self_receiver && param_idx == 0 {
        return false;
    }
    // Defining-module codegen already recorded this slot (`true` = `&T`, `false` =
    // owned `T`). A stale engine Owned stub is the one with no emission flag
    // (`Owned QuestId` vs a later `&QuestId` refresh). `Some(false)` is the
    // pass-by-value formal (`find_index(id: NodeId)`), not a stub to re-borrow.
    if sig
        .emitted_rust_ref_params
        .as_ref()
        .and_then(|flags| flags.get(param_idx))
        .is_some()
    {
        return false;
    }
    let Some(ty) = sig.param_types.get(param_idx) else {
        return false;
    };
    let bare_non_copy = param_type_is_owned_non_text(sig, param_idx)
        && !matches!(ty, Type::Reference(_) | Type::MutableReference(_))
        && !crate::codegen::rust::method_call_analyzer::MethodCallAnalyzer::is_copy_type_annotation_pub(
            ty,
        );
    matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Owned)
    ) && sig.has_self_receiver
        && param_idx > 0
        && bare_non_copy
}

/// True when `existing` already has a shared-ref formal that `incoming` would degrade
/// to a bare Owned `Custom` (e.g. stdlib `HashMap::get(&K)` vs collections.wj `key: K`).
///
/// Does **not** block defining-module codegen refresh: analyzer may wrap `key: Key` as
/// `Reference(Key)`+Borrowed from field reads while emission keeps owned `key: Key`
/// (`MemoryEngine::put`). Those refreshes carry `emitted_rust_ref_params`.
pub(crate) fn existing_has_stronger_shared_ref_contract(
    existing: &FunctionSignature,
    incoming: &FunctionSignature,
) -> bool {
    if incoming.emitted_rust_ref_params.is_some() && existing.emitted_rust_ref_params.is_none() {
        return false;
    }
    if normalize_signature_param_types(&existing.param_types)
        != normalize_signature_param_types(&incoming.param_types)
    {
        return false;
    }
    existing
        .param_ownership
        .iter()
        .enumerate()
        .any(|(idx, own)| {
            if existing.has_self_receiver && idx == 0 {
                return false;
            }
            // Codegen recorded owned emission for this slot — not a stdlib downgrade.
            if incoming
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(idx))
                .copied()
                == Some(false)
            {
                return false;
            }
            let existing_ref = existing
                .param_types
                .get(idx)
                .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
                || existing
                    .formal_param_type(idx)
                    .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
            matches!(own, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
                && existing_ref
                && incoming
                    .param_ownership
                    .get(idx)
                    .is_some_and(|o| matches!(o, OwnershipMode::Owned))
                && incoming
                    .param_types
                    .get(idx)
                    .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
        })
}

/// Restore stdlib `&K` lookup contracts when multipass poisoned them to owned `K`.
///
/// `qualified_name` is the call-site key (`HashMap::get`); `sig.name` may be bare `get`.
///
/// `declared` says whether the key's type path is a type the program declares: a user `struct Map` has no std
/// contract, so its `get` keeps the key ownership it was declared with.
pub(crate) fn restore_stdlib_collection_key_contract(
    sig: &mut FunctionSignature,
    qualified_name: Option<&str>,
    declared: &dyn Fn(&str) -> bool,
) {
    let lookup = qualified_name
        .filter(|n| n.contains("::"))
        .unwrap_or(sig.name.as_str());
    let Some(stdlib_sig) = SignatureRegistry::stdlib().get_signature(lookup) else {
        return;
    };
    let Some((receiver, _)) = lookup.rsplit_once("::") else {
        return;
    };
    let bare = receiver.rsplit("::").next().unwrap_or(receiver);
    let base = bare.split('<').next().unwrap_or(bare);
    if !crate::type_classification::is_map_type_name(base)
        && !crate::type_classification::is_set_type_name(base)
    {
        return;
    }
    if declared(receiver) {
        return;
    }
    for idx in 0..stdlib_sig.param_ownership.len() {
        if stdlib_sig.has_self_receiver && idx == 0 {
            continue;
        }
        if !matches!(
            stdlib_sig.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed)
        ) {
            continue;
        }
        let Some(Type::Reference(inner)) = stdlib_sig.param_types.get(idx) else {
            continue;
        };
        let degraded = matches!(sig.param_ownership.get(idx), Some(OwnershipMode::Owned))
            && sig
                .param_types
                .get(idx)
                .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)));
        if !degraded {
            continue;
        }
        if idx < sig.param_ownership.len() {
            sig.param_ownership[idx] = OwnershipMode::Borrowed;
        }
        if idx < sig.param_types.len() {
            sig.param_types[idx] = Type::Reference(inner.clone());
        }
        if idx < sig.formal_param_types.len() {
            sig.formal_param_types[idx] = stdlib_sig
                .formal_param_type(idx)
                .cloned()
                .unwrap_or_else(|| Type::Reference(inner.clone()));
        } else if sig.formal_param_types.is_empty() && idx < sig.param_types.len() {
            // Keep formal list empty — `formal_param_type` falls back to param_types.
        }
    }
}

pub(crate) fn signature_is_declaration_stub_like(sig: &FunctionSignature) -> bool {
    if sig.param_ownership.is_empty() {
        // Zero-argument functions have no ownership to refine — not stubs.
        // Declaration stubs have param_types populated but param_ownership
        // not yet inferred; zero-arg functions have both empty.
        if sig.param_types.is_empty() {
            return false;
        }
        return sig
            .param_types
            .iter()
            .all(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)));
    }
    has_stale_owned_non_copy_params(sig)
}

/// True when `local` still looks like a declaration stub and `global` has converged ownership.
pub fn prefer_converged_over_stub(local: &FunctionSignature, global: &FunctionSignature) -> bool {
    use crate::parser::Type;

    if normalize_signature_param_types(&local.param_types)
        != normalize_signature_param_types(&global.param_types)
    {
        return false;
    }
    if local.param_ownership == global.param_ownership {
        return false;
    }

    // Pattern 1: stub marks all params Owned; convergence introduces borrows (e.g. &mut Grid).
    // Empty param_ownership is a metadata stub — not "all owned" (see Pattern 6).
    let local_all_owned = !local.param_ownership.is_empty()
        && local
            .param_ownership
            .iter()
            .all(|o| matches!(o, OwnershipMode::Owned));
    let global_has_borrow = global
        .param_ownership
        .iter()
        .any(|o| matches!(o, OwnershipMode::Borrowed | OwnershipMode::MutBorrowed));
    if local_all_owned && global_has_borrow {
        return true;
    }

    // Pattern 2: stub marks string as Borrowed &str; convergence uses owned String.
    let local_stub_str_borrow = local
        .param_ownership
        .iter()
        .zip(&local.param_types)
        .any(|(o, t)| {
            matches!(o, OwnershipMode::Borrowed)
                && matches!(
                    t,
                    Type::Reference(inner) if matches!(inner.as_ref(), Type::Custom(s) if s == "str")
                )
        });
    let global_owned_string =
        global
            .param_ownership
            .iter()
            .zip(&global.param_types)
            .any(|(o, t)| {
                matches!(o, OwnershipMode::Owned)
                    && crate::codegen::rust::string_utilities::param_is_owned_string_type(t)
            });
    if local_stub_str_borrow && global_owned_string {
        return true;
    }

    // Pattern 3: stale dependency metadata marks non-copy args Owned while body analysis
    // converged them to borrowed (often with Reference(T) in param_types). Example:
    // engine QuestManager::is_quest_active(id: Owned QuestId) vs game quest/manager.wj
    // converged (id: Borrowed &QuestId).
    let skip_self = |idx: usize| local.has_self_receiver && idx == 0;
    if local
        .param_ownership
        .iter()
        .enumerate()
        .zip(global.param_ownership.iter())
        .any(|((idx, local_own), global_own)| {
            if skip_self(idx) {
                return false;
            }
            if !matches!(local_own, OwnershipMode::Owned) {
                return false;
            }
            if !matches!(
                global_own,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            ) {
                return false;
            }
            local.param_types.get(idx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && !crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    && !crate::codegen::rust::types::is_windjammer_text_type(t)
            })
        })
    {
        return true;
    }

    // Pattern 4: body-inferred borrow (local) vs converged owned formal (global).
    // Example: MannequinMesh::generate(config) — impl reads config twice (Borrowed) but
    // the formal consumes by value (Owned). Call sites must pass `config`, not `&config`.
    // Skip when global still looks like a stale engine stub (Pattern 3 inverse).
    if has_stale_owned_non_copy_params(global) {
        return false;
    }
    if local
        .param_ownership
        .iter()
        .enumerate()
        .zip(global.param_ownership.iter())
        .any(|((idx, local_own), global_own)| {
            if skip_self(idx) {
                return false;
            }
            if !matches!(
                local_own,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            ) {
                return false;
            }
            if !matches!(global_own, OwnershipMode::Owned) {
                return false;
            }
            global
                .formal_param_type(idx)
                .is_some_and(|t| !matches!(t, Type::Reference(_) | Type::MutableReference(_)))
        })
    {
        return true;
    }

    // Pattern 5: empty param_ownership (stale engine metadata) vs converged non-empty ownership.
    // Example: engine metadata.json has `MannequinMesh::generate` with `param_ownership: []`
    // while local analysis converged to `[Owned]`. Prefer the converged global.
    // Skip when global only adds body-inferred borrow over a bare owned formal stub.
    if local.param_ownership.is_empty() && !global.param_ownership.is_empty() {
        let skip_self = |idx: usize| local.has_self_receiver && idx == 0;
        let body_borrow_over_owned_stub =
            global
                .param_ownership
                .iter()
                .enumerate()
                .any(|(idx, global_own)| {
                    if skip_self(idx) {
                        return false;
                    }
                    matches!(
                        global_own,
                        OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
                    ) && local
                        .param_types
                        .get(idx)
                        .is_some_and(|_| param_type_is_owned_non_text(local, idx))
                });
        if !body_borrow_over_owned_stub {
            return true;
        }
    }

    // Pattern 6: body-inferred borrow on local vs metadata/declaration stub with bare owned formals.
    // Example: local `generate` has `[Borrowed]` from double-use body; global metadata has
    // `param_ownership: []` and `Custom(MannequinConfig)` — call sites must use global/owned formal.
    if global.param_ownership.is_empty() && !local.param_ownership.is_empty() {
        let skip_self = |idx: usize| local.has_self_receiver && idx == 0;
        if local
            .param_ownership
            .iter()
            .enumerate()
            .any(|(idx, local_own)| {
                if skip_self(idx) {
                    return false;
                }
                matches!(
                    local_own,
                    OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
                ) && global
                    .param_types
                    .get(idx)
                    .is_some_and(|_t| param_type_is_owned_non_text(global, idx))
            })
        {
            return true;
        }
    }

    // Pattern 7: Phase 3 wrapped borrowed params as Reference(T) in global; per-file stub still bare.
    // Example: ComponentRegistry::add(data: Vec<u8>) call sites need &data from converged global.
    // Never promote body-inferred borrow over a metadata stub with bare owned formals (MannequinMesh::generate).
    if body_borrow_must_not_replace_owned_formal_stub(local, global) {
        return false;
    }
    if !has_stale_owned_non_copy_params(global)
        && global.param_types.iter().enumerate().any(|(idx, g_ty)| {
            matches!(g_ty, Type::Reference(_) | Type::MutableReference(_))
                && local.param_types.get(idx).is_some_and(|l| {
                    !matches!(l, Type::Reference(_) | Type::MutableReference(_))
                        && normalize_signature_param_types(std::slice::from_ref(l))
                            == normalize_signature_param_types(std::slice::from_ref(g_ty))
                })
        })
    {
        return true;
    }

    false
}

/// Block promotion when body-inferred borrow would overwrite a metadata/declaration stub
/// that still shows a bare owned formal (`param_ownership: []`, `Custom(T)` param type).
pub fn body_borrow_must_not_replace_owned_formal_stub(
    existing: &FunctionSignature,
    converged: &FunctionSignature,
) -> bool {
    if !existing.param_ownership.is_empty() {
        return false;
    }
    let skip_self = |idx: usize| existing.has_self_receiver && idx == 0;
    converged
        .param_ownership
        .iter()
        .enumerate()
        .any(|(idx, converged_own)| {
            if skip_self(idx) {
                return false;
            }
            matches!(
                converged_own,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            ) && existing
                .param_types
                .get(idx)
                .is_some_and(|_| param_type_is_owned_non_text(existing, idx))
        })
}

/// Block promotion when body-inferred borrow would overwrite a correct engine/converged
/// owned formal for a Copy struct param (MannequinMesh::generate(config: MannequinConfig)).
pub(crate) fn body_borrow_must_not_replace_owned_copy_formal(
    existing: &FunctionSignature,
    converged: &FunctionSignature,
    copy_structs: &std::collections::HashSet<String>,
) -> bool {
    use crate::parser::Type;

    if existing.param_ownership.is_empty() || converged.param_ownership.is_empty() {
        return false;
    }
    let skip_self = |idx: usize| existing.has_self_receiver && idx == 0;
    existing
        .param_ownership
        .iter()
        .enumerate()
        .zip(converged.param_ownership.iter())
        .any(|((idx, existing_own), converged_own)| {
            if skip_self(idx) {
                return false;
            }
            if !matches!(existing_own, OwnershipMode::Owned) {
                return false;
            }
            if !matches!(
                converged_own,
                OwnershipMode::Borrowed | OwnershipMode::MutBorrowed
            ) {
                return false;
            }
            existing.param_types.get(idx).is_some_and(|t| {
                matches!(t, Type::Custom(name) if copy_structs.contains(name))
                    && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
            })
        })
}

/// Cross-file static impl: global body analysis marked text params `Borrowed` while the caller's
/// local registry still carries declaration stubs (`Owned` + bare `String`).
pub(crate) fn global_has_borrowed_text_over_local_owned_stub(
    local: &FunctionSignature,
    global: &FunctionSignature,
) -> bool {
    if local.has_self_receiver != global.has_self_receiver {
        return false;
    }
    for idx in 0..local
        .param_ownership
        .len()
        .min(global.param_ownership.len())
    {
        if local.has_self_receiver && idx == 0 {
            continue;
        }
        let local_owned_text = matches!(local.param_ownership.get(idx), Some(OwnershipMode::Owned))
            && local.param_types.get(idx).is_some_and(|t| {
                crate::codegen::rust::types::is_windjammer_text_type(t)
                    && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
            });
        let global_borrowed_text = matches!(
            global.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        ) && global.param_types.get(idx).is_some_and(|t| {
            crate::codegen::rust::types::is_windjammer_text_type(t)
                || crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
        });
        if local_owned_text && global_borrowed_text {
            return true;
        }
    }
    false
}

/// `b` has `Reference(T)` params with `Borrowed`/`MutBorrowed` ownership where `a` has
/// bare `T` (owned stub or body-converged borrow without registry wrap). Indicates `b`
/// was refined by body analysis / Phase-3 promotion and should be preferred.
/// Ignores the self param (idx 0 when `has_self_receiver`).
pub(crate) fn converged_has_reference_params_over_bare(
    a: &FunctionSignature,
    b: &FunctionSignature,
) -> bool {
    let min_len = a.param_ownership.len().min(b.param_ownership.len());
    for idx in 0..min_len {
        if a.has_self_receiver && idx == 0 {
            continue;
        }
        let a_bare = a.param_types.get(idx).is_some_and(|t| {
            !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                && !crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
        });
        let a_owned_bare =
            matches!(a.param_ownership.get(idx), Some(OwnershipMode::Owned)) && a_bare;
        // Multipass: per-caller registry may already show Borrowed ownership while
        // param_types stayed bare `Custom(T)` (engine stub + global merge). Prefer global
        // entries that wrapped the converged borrow as `Reference(T)`.
        let a_borrowed_bare = matches!(
            a.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        ) && a_bare;
        let b_borrowed_ref = matches!(
            b.param_ownership.get(idx),
            Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
        ) && b
            .param_types
            .get(idx)
            .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
        if (a_owned_bare || a_borrowed_bare) && b_borrowed_ref {
            // Codegen-recorded owned Rust formals (`emitted_rust_ref_params[idx] == false`)
            // must not lose to stale global `Reference(T)` borrow stubs (regression-060 `other: Lsn`).
            if a.emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(idx))
                .copied()
                == Some(false)
            {
                continue;
            }
            return true;
        }
    }
    false
}
