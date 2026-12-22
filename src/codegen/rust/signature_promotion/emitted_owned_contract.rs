//! Whether an argument slot was emitted owned, and when that beats a stale shared borrow.

use super::param_shapes::signature_param_shapes_compatible;
use super::stdlib_homonyms::signature_is_wj_std_stub_or_runtime_qualified;
use super::stub_convergence::{
    converged_has_reference_params_over_bare, param_is_stale_engine_owned_stub,
};
use super::{param_type_is_owned_non_text, sig_simple_name};
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

pub(crate) fn method_registry_reflects_emitted_owned(sig: &FunctionSignature) -> bool {
    sig.param_ownership.iter().enumerate().any(|(idx, _own)| {
        if sig.has_self_receiver && idx == 0 {
            return false;
        }
        emitted_owned_arg_contract(sig, idx)
    })
}

/// Single argument emits as owned non-text in generated Rust (not `&T` / `&mut T`).
pub(crate) fn emitted_owned_arg_contract(sig: &FunctionSignature, param_idx: usize) -> bool {
    // Stale engine metadata (`Owned QuestId` on `is_quest_active`) must not beat defining-
    // module codegen refresh (`&QuestId`) at call sites.
    if param_is_stale_engine_owned_stub(sig, param_idx) {
        return false;
    }
    // True `&mut T` formals must keep mut-borrow at call sites. Distinguishing that from
    // owned `mut T` bindings (field mutation on bare Custom / AppDeps): the latter records
    // `emitted_rust_ref_params[idx] == false` and keeps a bare formal / param type.
    let param_is_mut_ref = sig
        .param_types
        .get(param_idx)
        .is_some_and(|t| matches!(t, Type::MutableReference(_)));
    let formal_is_explicit_mut_ref = sig
        .formal_param_type(param_idx)
        .is_some_and(|t| matches!(t, Type::MutableReference(_)));
    if param_is_mut_ref || formal_is_explicit_mut_ref {
        return false;
    }
    // Codegen-confirmed emission beats stale analyzer ownership. `false` means the
    // Rust formal is not shared `&T` (owned `T` or `&mut T`). Owned wins here for
    // Copy aggregates kept pass-by-value despite field-read Borrowed analysis
    // (`BatchHandle` / regression-060). True `&mut T` already returned above via
    // MutableReference. Scanner-borrowed formals that emit `&T` record `true`.
    if let Some(ref flags) = sig.emitted_rust_ref_params {
        if flags.get(param_idx).copied().unwrap_or(false) {
            return false;
        }
        if flags.get(param_idx).copied() == Some(false) {
            // `false` means "not shared `&T`" — owned `T` *or* `&mut T`. MutBorrowed
            // without a MutableReference wrap must not claim owned (call sites need
            // `&mut self.field` before formal emission syncs MutableReference).
            if matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::MutBorrowed)
            ) {
                // MutBorrowed without a MutableReference wrap is `&mut T` at call sites
                // (`apply_rotation(t: Transform)` → `t: &mut Transform`). Owned `mut T`
                // bindings (AppDeps) sync ownership to Owned after bare emission — they
                // do not stay MutBorrowed. Never claim owned from emitted=false + Custom.
                return false;
            }
            // Codegen-confirmed non-ref emission is owned even when analyzer ownership
            // is still Borrowed: plain WJ `string` (`build_html(name: String)`) and bare
            // Custom aggregates (`MemoryEngine::put(key: Key)` after field-read Borrowed).
            // Readonly demotion (`MemoryEngine::get` → `key: &Key`) records
            // `emitted_rust_ref_params[idx] == true`.
            if matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::Borrowed)
            ) {
                if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                    sig, param_idx,
                ) {
                    return true;
                }
                if let Some(formal) = sig.formal_param_type(param_idx) {
                    if matches!(formal, Type::Custom(_))
                        && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                        && !crate::codegen::rust::types::is_windjammer_text_type(formal)
                    {
                        return true;
                    }
                }
                // Analyzer Borrowed on Vec/map is `&Vec` / `&Map` (readonly `.len()` /
                // `[i]` / `for i in items { *i }`). Consuming for-in is Owned at
                // inference (step 6) — do not override Borrowed as owned emission.
                return false;
            }
            return !param_type_is_borrowed_text(sig, param_idx);
        }
    }

    // Shared-ref / runtime-scanner Borrowed contracts without an owned-emission
    // record must not be treated as owned (json::get `&Value`, etc.).
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Borrowed)
    ) {
        // Borrowed Vec/map → shared-ref emission (`&Vec<T>`), not owned containers.
        return false;
    }
    let analyzer_mut = matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::MutBorrowed)
    );
    if analyzer_mut {
        // MutBorrowed is `&mut T` until codegen syncs a true owned `mut T` binding
        // (ownership becomes Owned). Bare Custom / Vec must not claim owned.
        return false;
    }

    // Copy aggregates always emit owned formals — formal generation strips spurious `&T`
    // from field-read Borrowed analysis (`other: Lsn`). Claiming owned here prevents
    // call sites from emitting `&through` into an owned Lsn formal (regression-053/060).
    //
    // Bare non-Copy Custom with Borrowed ownership emits `&T` (keys_equal) — do not
    // claim owned for those. MutBorrowed Copy (`&mut PlayerState`) already returned above.
    if let Some(formal) = sig
        .formal_param_type(param_idx)
        .or_else(|| sig.param_types.get(param_idx))
    {
        let bare = match formal {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        let is_copy_aggregate = (crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
            || matches!(
                bare,
                Type::Custom(name)
                    if crate::type_classification::is_known_copy_aggregate(name)
            ))
            && !crate::type_classification::is_copy_pass_by_value_formal(bare);
        // Copy aggregates always emit owned formals — formal generation strips spurious
        // `&T` from field-read Borrowed analysis (`other: Lsn`). Stale `Reference(Lsn)` in
        // formal_param_types must not force call-site `&through` (regression-060).
        if is_copy_aggregate && !param_type_is_borrowed_text(sig, param_idx) {
            let emits_shared_ref = sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(param_idx))
                .copied()
                == Some(true);
            if !emits_shared_ref {
                return true;
            }
        }
        // Bare Custom formal + Owned ownership (codegen refresh) beats stale Reference wrap
        // in param_types when emitted_rust_ref_params records owned emission.
        if matches!(formal, Type::Custom(_))
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
            && matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::Owned)
            )
            && sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(param_idx))
                .copied()
                != Some(true)
        {
            return true;
        }
        // Bare Custom with body-inferred Borrowed still emits owned when formal gen
        // strips Copy-aggregate `&T` (`other: Lsn`). Prefer owned contract whenever the
        // emitted formal is bare Custom and not text — except non-Copy structs that
        // truly demote to `&T` (keys_equal), detected via param_types Reference wrap
        // without an owned emitted_rust_ref_params=false record.
        if matches!(formal, Type::Custom(_))
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
            && is_copy_aggregate
        {
            return true;
        }
        if is_copy_aggregate
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
        {
            return true;
        }
        let is_bare_custom_struct = matches!(formal, Type::Custom(_));
        let analyzer_borrows = matches!(
            sig.param_ownership.get(param_idx),
            Some(OwnershipMode::Borrowed)
        );
        let param_types_ref = sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)));
        // Bare Custom + Owned (or Copy aggregate) → owned emission. Body-converged
        // Borrowed on non-Copy Custom (QuestId map-key lookup) must NOT claim owned —
        // call sites need `&QuestId`. Copy aggregates (Lsn) already returned above via
        // `is_copy_aggregate`; codegen-refreshed owned formals use emitted_rust_ref=false.
        // True non-Copy `&T` demotion also wraps `param_types` as Reference or sets
        // emitted_rust_ref=true.
        if is_bare_custom_struct
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
            && !param_types_ref
            && (is_copy_aggregate || !analyzer_borrows)
        {
            return true;
        }
        // Bare Custom WJ formal with stale Reference wrap: when codegen recorded owned
        // emission (`emitted_rust_ref_params[idx] == false`) we already returned above.
        // When the flag is absent but ownership was refreshed to Owned, trust owned.
        if is_bare_custom_struct
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
            && matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::Owned)
            )
        {
            return true;
        }
        if is_bare_custom_struct
            && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
            && !param_type_is_borrowed_text(sig, param_idx)
            && !analyzer_borrows
        {
            return true;
        }
    }

    // Non-Copy non-text WJ formals emit as owned in generated Rust when the body
    // actually consumes the param (regression-055 `engine.put(key: Key)`, regression-056 Vec<u8>).
    // When body-convergence says Borrowed AND param_types confirms Reference(T),
    // the codegen formal generation emits `&T` — respect that here.
    if let Some(formal) = sig
        .formal_param_type(param_idx)
        .or_else(|| sig.param_types.get(param_idx))
    {
        let bare = match formal {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        let converged_to_ref = sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
            && matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::Borrowed)
            );
        let is_non_copy_non_text =
            !crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                sig, param_idx,
            ) && !crate::codegen::rust::type_analysis::is_copy_type(bare)
                && !matches!(bare, Type::Reference(_) | Type::MutableReference(_))
                && !crate::codegen::rust::string_utilities::param_is_rust_str_ref(bare)
                && !crate::codegen::rust::types::is_windjammer_text_type(bare)
                && !matches!(
                    sig.param_ownership.get(param_idx),
                    Some(OwnershipMode::MutBorrowed)
                )
                && !converged_to_ref;
        let is_vec = bare.is_vec_type();
        // Vec defaults to owned emission (regression-056), but body-converged `&Vec` / Borrowed
        // must not claim an owned contract — call sites need `&arg` (cross-crate upload_*).
        if is_non_copy_non_text || (is_vec && !converged_to_ref) {
            if matches!(
                sig.param_ownership.get(param_idx),
                Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
            ) && crate::codegen::rust::call_signature_resolution::formal_type_honors_converged_borrow(
                formal,
            ) {
                return false;
            }
            return true;
        }
    }

    if sig
        .param_types
        .get(param_idx)
        .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
        && !sig
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.get(param_idx).copied() == Some(false))
    {
        // Copy aggregates (`Lsn`) emit owned Rust formals even when analyzer left
        // `Reference(T)` without codegen refresh (regression-060).
        if let Some(bare) = sig.param_types.get(param_idx).map(|t| match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        }) {
            if (crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
                || matches!(
                    bare,
                    Type::Custom(name)
                        if crate::type_classification::is_known_copy_aggregate(name)
                ))
                && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                && !param_type_is_borrowed_text(sig, param_idx)
            {
                return true;
            }
        }
        // Bare Custom / Copy-aggregate formals still emit owned even when param_types
        // was promoted to MutableReference by body analysis (handled above).
        return false;
    }
    // Do NOT call effective_param_ownership here — it calls this function (recursion).
    matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Owned)
    ) && param_type_is_owned_non_text(sig, param_idx)
}

fn param_type_is_borrowed_text(sig: &FunctionSignature, param_idx: usize) -> bool {
    sig.formal_param_type(param_idx)
        .or_else(|| sig.param_types.get(param_idx))
        .is_some_and(|t| {
            // Only actual Rust shared-text refs — bare WJ `string`/`String` is owned.
            crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                || crate::codegen::rust::string_utilities::param_is_rust_string_ref(t)
                || matches!(
                    t,
                    Type::Reference(inner)
                        if crate::codegen::rust::types::is_windjammer_text_type(inner)
                )
        })
}

/// Global converged `Reference(T)` must not beat a concrete impl whose emitted Rust formals
/// are owned non-text (MemoryEngine::range_scan vs stale trait/body borrow metadata).
pub(crate) fn emitted_owned_beats_stale_global_borrow(
    local: &FunctionSignature,
    global: &FunctionSignature,
) -> bool {
    // Only codegen-refreshed signatures (with emitted_rust_ref_params) beat global
    // converged borrow — not bare declaration stubs with param_ownership: Owned.
    local.emitted_rust_ref_params.is_some()
        && method_registry_reflects_emitted_owned(local)
        && converged_has_reference_params_over_bare(local, global)
}

/// Codegen-refreshed `emitted_rust_ref_params` beats same-key analysis-only metadata
/// (cross-file `ComponentRegistry::register` → `&str` call sites in a later module).
pub(crate) fn codegen_refreshed_beats_analysis_only(
    preferred: &FunctionSignature,
    other: &FunctionSignature,
) -> bool {
    preferred.emitted_rust_ref_params.is_some() && other.emitted_rust_ref_params.is_none()
}

/// User-owned refresh beats runtime-std shared-ref when they share a suffix but differ
/// in qualification (`join` vs `strings::join`).
///
/// The shared-ref side must actually be a stdlib/runtime API. An importer stub
/// (`run_parquet_load` all-false) must not beat defining-module crate-prefix
/// demotion (`sf1_cli::run_parquet_load` `[true, true, false, …]`) just because
/// the names differ.
pub(crate) fn owned_user_refresh_beats_stdlib_shared_ref(
    owned: &FunctionSignature,
    shared: &FunctionSignature,
) -> bool {
    // Runtime-qualified stdlib (`strings::contains`) must not lose to a bare
    // `contains` owned stub — that forced `String::from` on `&str` needles.
    // Distinct-shape user APIs (`join(string, string)` vs `strings::join(Vec, str)`)
    // still beat the homonym.
    if signature_is_wj_std_stub_or_runtime_qualified(shared)
        && shared.name.contains("::")
        && !owned.name.contains("::")
        && signature_param_shapes_compatible(owned, shared)
    {
        return false;
    }
    let same_suffix = sig_simple_name(&shared.name) == sig_simple_name(&owned.name);
    let distinct_api =
        shared.name != owned.name || !signature_param_shapes_compatible(owned, shared);
    (method_registry_reflects_emitted_owned(owned) || !owned.formal_param_types.is_empty())
        && !signature_is_wj_std_stub_or_runtime_qualified(owned)
        && same_suffix
        && distinct_api
        && (signature_is_wj_std_stub_or_runtime_qualified(shared)
            || !signature_param_shapes_compatible(owned, shared))
        && shared
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.iter().any(|&f| f))
}
