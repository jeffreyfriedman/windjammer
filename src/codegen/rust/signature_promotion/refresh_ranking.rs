//! Picking the strongest of several codegen-refreshed signatures: owned, shared and mutable emission.

use super::emitted_owned_contract::{
    codegen_refreshed_beats_analysis_only, emitted_owned_arg_contract,
    emitted_owned_beats_stale_global_borrow, method_registry_reflects_emitted_owned,
    owned_user_refresh_beats_stdlib_shared_ref,
};
use super::param_shapes::signature_param_shapes_compatible;
use super::sig_simple_name;
use super::stdlib_homonyms::signature_is_wj_std_stub_or_runtime_qualified;
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

pub(crate) fn pick_codegen_refreshed_signature<I>(candidates: I) -> Option<FunctionSignature>
where
    I: IntoIterator<Item = Option<FunctionSignature>>,
{
    let mut first = None;
    let mut refresh_without_shared_ref = None;
    let mut shared_ref_refresh = None;
    let mut mut_borrow_refresh = None;
    for cand in candidates {
        let Some(sig) = cand else {
            continue;
        };
        // MutBorrowed is a live `&mut T` contract even before param_types wrap
        // (`apply_rotation(t: Transform)`). Requiring MutableReference let AST
        // Owned stubs win via `owned_better` and drop `&mut` at call sites.
        let has_mut_borrow = sig.param_ownership.iter().enumerate().any(|(idx, own)| {
            matches!(own, OwnershipMode::MutBorrowed) && !emitted_owned_arg_contract(&sig, idx)
        });
        // `&mut self` alone must not freeze the first MutBorrowed candidate: a later
        // codegen-refreshed Owned String formal (`Logger::info` emit `[false, false]`)
        // would otherwise lose to an analysis-only Borrowed + `Reference(str)` leaf
        // that also carries MutBorrowed self (P3.603 passthrough logger lit).
        if has_mut_borrow {
            let better = mut_borrow_refresh.as_ref().is_none_or(|incumbent| {
                codegen_refreshed_beats_analysis_only(&sig, incumbent)
                    || emitted_owned_beats_stale_global_borrow(&sig, incumbent)
                    || owned_emission_slot_count(&sig) > owned_emission_slot_count(incumbent)
            });
            if better {
                mut_borrow_refresh = Some(sig.clone());
            }
            // Still record all-false emit refreshes so Owned string slots are not dropped
            // when this candidate also has MutBorrowed self.
            if let Some(ref flags) = sig.emitted_rust_ref_params {
                if !flags.iter().any(|&f| f) {
                    let owned_better =
                        |candidate: &FunctionSignature, incumbent: &FunctionSignature| {
                            method_registry_reflects_emitted_owned(candidate)
                                && !method_registry_reflects_emitted_owned(incumbent)
                                || candidate
                                    .param_ownership
                                    .iter()
                                    .filter(|o| matches!(o, OwnershipMode::Owned))
                                    .count()
                                    > incumbent
                                        .param_ownership
                                        .iter()
                                        .filter(|o| matches!(o, OwnershipMode::Owned))
                                        .count()
                        };
                    match refresh_without_shared_ref {
                        None => refresh_without_shared_ref = Some(sig.clone()),
                        Some(ref incumbent) if owned_better(&sig, incumbent) => {
                            refresh_without_shared_ref = Some(sig.clone());
                        }
                        Some(_) => {}
                    }
                }
            }
            continue;
        }
        if let Some(ref flags) = sig.emitted_rust_ref_params {
            // Prefer defining-module refresh that confirmed at least one `&str`/`&T`
            // slot over importer stubs with all-false emission flags — but defer when a
            // later candidate is a user-owned API clashing on suffix (`join` vs `strings::join`).
            if flags.iter().any(|&f| f) {
                // Homonyms (`log::error` vs `ServerResponse::error`) must not steal
                // shared-ref preference from a different arity / qualified name.
                let arity_ok = first.as_ref().is_none_or(|prev: &FunctionSignature| {
                    let prev_n = prev
                        .param_ownership
                        .len()
                        .saturating_sub(usize::from(prev.has_self_receiver_slot()));
                    let sig_n = sig
                        .param_ownership
                        .len()
                        .saturating_sub(usize::from(sig.has_self_receiver_slot()));
                    prev_n == sig_n
                });
                let identity = first
                    .as_ref()
                    .or(refresh_without_shared_ref.as_ref())
                    .or(shared_ref_refresh.as_ref());
                let same_fn = identity.is_none_or(|prev: &FunctionSignature| {
                    sig_simple_name(&prev.name) == sig_simple_name(&sig.name)
                });
                if arity_ok && same_fn {
                    match &shared_ref_refresh {
                        None => shared_ref_refresh = Some(sig),
                        Some(incumbent) if defining_mixed_owned_emission_beats(&sig, incumbent) => {
                            shared_ref_refresh = Some(sig);
                        }
                        Some(incumbent)
                            if !signature_param_shapes_compatible(&sig, incumbent)
                                && !signature_is_wj_std_stub_or_runtime_qualified(&sig)
                                && signature_is_wj_std_stub_or_runtime_qualified(incumbent) =>
                        {
                            // Distinct APIs (`join(string, string)` vs `strings::join(Vec, str)`):
                            // do not let first-shared-ref keep the stdlib homonym.
                            shared_ref_refresh = Some(sig);
                        }
                        Some(_) => {}
                    }
                }
                continue;
            }
            let owned_better = |candidate: &FunctionSignature, incumbent: &FunctionSignature| {
                method_registry_reflects_emitted_owned(candidate)
                    && !method_registry_reflects_emitted_owned(incumbent)
                    || candidate
                        .param_ownership
                        .iter()
                        .filter(|o| matches!(o, OwnershipMode::Owned))
                        .count()
                        > incumbent
                            .param_ownership
                            .iter()
                            .filter(|o| matches!(o, OwnershipMode::Owned))
                            .count()
            };
            match refresh_without_shared_ref {
                None => refresh_without_shared_ref = Some(sig.clone()),
                Some(ref incumbent) if owned_better(&sig, incumbent) => {
                    refresh_without_shared_ref = Some(sig);
                }
                Some(_) => {}
            }
            continue;
        }
        if !sig.formal_param_types.is_empty()
            && !signature_is_wj_std_stub_or_runtime_qualified(&sig)
            && method_registry_reflects_emitted_owned(&sig)
        {
            match refresh_without_shared_ref {
                None => refresh_without_shared_ref = Some(sig.clone()),
                Some(ref incumbent)
                    if method_registry_reflects_emitted_owned(&sig)
                        && !method_registry_reflects_emitted_owned(incumbent) =>
                {
                    refresh_without_shared_ref = Some(sig.clone());
                }
                Some(_) => {}
            }
        }
        if first.is_none() {
            first = Some(sig);
        }
    }
    if let (Some(shared), Some(owned)) = (&shared_ref_refresh, &refresh_without_shared_ref) {
        if sig_simple_name(&shared.name) != sig_simple_name(&owned.name) {
            return Some(owned.clone());
        }
        if owned_user_refresh_beats_stdlib_shared_ref(owned, shared) {
            return Some(owned.clone());
        }
    }
    // User `join(string, string)` with no `emitted_rust_ref_params` yet only lands
    // in `first`. Do not let first-shared-ref keep `strings::join(Vec, str)`.
    if let (Some(shared), Some(user)) = (&shared_ref_refresh, &first) {
        if sig_simple_name(&shared.name) != sig_simple_name(&user.name) {
            return Some(user.clone());
        }
        if !signature_param_shapes_compatible(user, shared)
            && !signature_is_wj_std_stub_or_runtime_qualified(user)
            && signature_is_wj_std_stub_or_runtime_qualified(shared)
        {
            return Some(user.clone());
        }
    }
    // P3.619/620: codegen Owned Custom (`emitted=false`) beats stale MutBorrowed
    // that would otherwise win via `mut_borrow_refresh` and emit `&mut` into owned
    // cross-crate formals. Live `&mut T` (MutableReference) still wins above.
    if let (Some(mut_b), Some(owned)) = (&mut_borrow_refresh, &refresh_without_shared_ref) {
        if owned_custom_beats_stale_mut_borrow(owned, mut_b) {
            return Some(owned.clone());
        }
    }
    shared_ref_refresh
        .or(mut_borrow_refresh)
        .or(refresh_without_shared_ref)
        .or(first)
}

/// Owned slots that codegen did **not** emit as Rust `&T` / `&str`.
///
/// Path-dep mixed formals (`field: &str`, `value: String`) score 1. An importer
/// stub that marks every string slot shared-ref (`[true, true]`) scores 0.
pub(crate) fn owned_emission_slot_count(sig: &FunctionSignature) -> usize {
    sig.param_ownership
        .iter()
        .enumerate()
        .filter(|(idx, _)| {
            if sig.has_self_receiver && *idx == 0 {
                return false;
            }
            // Codegen-owned `String` (`emitted=false`) counts even when analyzer
            // ownership is still Borrowed from interpolation/`contains` reads.
            emitted_owned_arg_contract(sig, *idx)
        })
        .count()
}

/// Defining-module mixed formals (`[&str, String]`) beat importer all-ref stubs.
///
/// The candidate must itself be mixed (at least one shared-ref slot *and* one
/// owned-emission slot). An all-owned importer stub must not "win" just because
/// it has more `false` flags than a correctly demoted mixed API.
///
// arity / shape must match. A corrupted longer mixed signature
/// (`VoxelMaterialEditor::new` with 6× `MaterialPalette` slots) must not block a
/// correct one-param owned refresh via `owned_emission_slot_count` alone.
pub(crate) fn defining_mixed_owned_emission_beats(
    candidate: &FunctionSignature,
    incumbent: &FunctionSignature,
) -> bool {
    signature_param_shapes_compatible(candidate, incumbent)
        && signature_has_mixed_shared_and_owned_emission(candidate)
        && owned_emission_slot_count(candidate) > owned_emission_slot_count(incumbent)
}

/// Defining-module formal emit demoted WJ `string` slots to `&str` while `snapshot`
/// still records those slots as owned `String`.
///
/// `defining_mixed_owned_emission_beats` counts `emitted=false` slots, so the
/// snapshot (more owned strings, one borrowed `Vec`) outranks the emit (owned
/// `Vec`s, `&str` tails). Call sites then borrow the vec and move the strings
/// (P3.781 `aging`).
pub(crate) fn defining_text_demotion_beats_owned_string_snapshot(
    defining: &FunctionSignature,
    snapshot: &FunctionSignature,
) -> bool {
    let Some(flags) = defining.emitted_rust_ref_params.as_ref() else {
        return false;
    };
    let n = defining
        .param_ownership
        .len()
        .min(snapshot.param_ownership.len())
        .min(flags.len());
    (0..n).any(|idx| {
        if defining.has_self_receiver && idx == 0 {
            return false;
        }
        if !flags[idx] {
            return false;
        }
        let text_ref = defining.param_types.get(idx).is_some_and(|t| {
            crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                || matches!(
                    t,
                    Type::Reference(inner) | Type::MutableReference(inner)
                        if crate::codegen::rust::types::is_windjammer_text_type(inner)
                )
        }) || defining.formal_param_type(idx).is_some_and(|t| {
            crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                || matches!(
                    t,
                    Type::Reference(inner) | Type::MutableReference(inner)
                        if crate::codegen::rust::types::is_windjammer_text_type(inner)
                )
        });
        if !text_ref {
            return false;
        }
        let snapshot_shared = snapshot
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(idx).copied())
            == Some(true)
            || snapshot
                .param_types
                .get(idx)
                .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref);
        !snapshot_shared
    })
}

/// Codegen recorded both a shared-ref slot and an owned-emission slot
/// (`require_nonempty(field: &str, value: String)` → `[true, false]`).
pub(crate) fn signature_has_mixed_shared_and_owned_emission(sig: &FunctionSignature) -> bool {
    owned_emission_slot_count(sig) > 0
        && sig
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.iter().any(|&f| f))
}

/// True when `preferred` recorded at least one `&mut T` formal and `other` did not.
pub(crate) fn mut_borrow_emission_beats(
    preferred: &FunctionSignature,
    other: &FunctionSignature,
) -> bool {
    let pref_mut = preferred
        .param_ownership
        .iter()
        .enumerate()
        .any(|(idx, own)| {
            matches!(own, OwnershipMode::MutBorrowed)
                && preferred
                    .param_types
                    .get(idx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)))
        });
    let other_mut = other.param_ownership.iter().enumerate().any(|(idx, own)| {
        matches!(own, OwnershipMode::MutBorrowed)
            && other
                .param_types
                .get(idx)
                .is_some_and(|t| matches!(t, Type::MutableReference(_)))
    });
    pref_mut && !other_mut
}

/// Prefer restored/AST-owned `Custom(T)` over stale `MutBorrowed` analysis that
/// misread field moves (`reply.body`) as `&mut` mutation (HTTP adapter class).
///
/// P3.619 / P3.620: path-dep Owned + `emitted_rust_ref_params[i]=false` must also
/// beat importer/analyzer `MutBorrowed` on bare Custom (`matches_cron(cron)` /
/// `emit(bus)`), which otherwise wins via `pick_codegen_refreshed_signature`'s
/// `mut_borrow_refresh` preference and forces `&mut` into owned formals.
///
/// Requires **explicit** `emitted_rust_ref_params[i] == false` so analysis-only
/// AST Owned stubs (no emission flags) cannot erase live `MutBorrowed` before
/// formal refresh wraps `&mut Transform` (`apply_rotation` / `fill_grid`).
pub(crate) fn owned_custom_beats_stale_mut_borrow(
    owned_side: &FunctionSignature,
    mut_side: &FunctionSignature,
) -> bool {
    // Codegen-confirmed `&mut T` is never a stale field-move misread
    // (`apply_rotation` / `fill_grid` after formal refresh).
    if mut_side
        .param_types
        .iter()
        .any(|t| matches!(t, Type::MutableReference(_)))
        || mut_side
            .formal_param_types
            .iter()
            .any(|t| matches!(t, Type::MutableReference(_)))
    {
        return false;
    }
    for (idx, own) in owned_side.param_ownership.iter().enumerate() {
        if !matches!(own, OwnershipMode::Owned) {
            continue;
        }
        if !matches!(
            mut_side.param_ownership.get(idx),
            Some(OwnershipMode::MutBorrowed)
        ) {
            continue;
        }
        // Explicit codegen owned emission — not analysis-only AST Owned stubs.
        if owned_side
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(idx))
            .copied()
            != Some(false)
        {
            continue;
        }
        if owned_side
            .formal_param_type(idx)
            .is_some_and(|t| matches!(t, Type::Custom(_)))
            && emitted_owned_arg_contract(owned_side, idx)
        {
            return true;
        }
    }
    false
}

/// True when `preferred` recorded at least one shared-ref formal and `other` did not.
///
/// Importer stubs often keep `emitted_rust_ref_params = Some([false, …])` while the
/// defining module refreshed `&str` slots to `true` — prefer the defining refresh.
pub(crate) fn shared_ref_emission_beats(
    preferred: &FunctionSignature,
    other: &FunctionSignature,
) -> bool {
    let pref_has = preferred
        .emitted_rust_ref_params
        .as_ref()
        .is_some_and(|f| f.iter().any(|&x| x));
    let other_has = other
        .emitted_rust_ref_params
        .as_ref()
        .is_some_and(|f| f.iter().any(|&x| x));
    pref_has && !other_has
}
