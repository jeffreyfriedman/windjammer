//! Preferring the candidate that takes `&T` or `&str` over an owned stub.

use super::bare_formals::bare_formal_is_vec_or_map;
use super::emitted_owned_contract::emitted_owned_arg_contract;
use super::param_shapes::signature_param_shapes_compatible;
use super::refresh_ranking::{
    defining_mixed_owned_emission_beats, mut_borrow_emission_beats, shared_ref_emission_beats,
};
use super::sig_simple_name;
use super::stdlib_homonyms::{
    local_owned_wj_string_api_beats_borrowed_homonym, signature_is_wj_std_stub_or_runtime_qualified,
};
use super::stub_convergence::param_is_stale_engine_owned_stub;
use crate::analyzer::FunctionSignature;

/// Codegen already confirmed this slot is an owned `String` (emit flags present,
/// slot not lowered to `&str`). An analysis-only `&mut self` stub must not win
/// the call-site signature and peel `.to_string()`.
fn codegen_owned_string_slot_beats_mut_self_stub(
    preferred: &FunctionSignature,
    param_idx: usize,
) -> bool {
    if preferred.emitted_rust_ref_params.is_none() {
        return false;
    }
    let arg_index = if preferred.has_self_receiver_slot() && param_idx > 0 {
        param_idx - 1
    } else {
        param_idx
    };
    crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
        preferred, arg_index,
    ) || emitted_owned_arg_contract(preferred, param_idx)
}

pub(crate) fn prefer_shared_ref_signature(
    preferred: Option<FunctionSignature>,
    challenger: Option<&FunctionSignature>,
    param_idx: usize,
) -> Option<FunctionSignature> {
    let Some(challenger) = challenger else {
        return preferred;
    };
    // Import-alias / foreign-fn collision: `owned_pkg::get` must not inherit
    // `borrowed_pkg::query_get` shared-ref flags just because shapes match.
    if preferred
        .as_ref()
        .is_some_and(|pref| sig_simple_name(&pref.name) != sig_simple_name(&challenger.name))
    {
        return preferred;
    }
    // Runtime-scanned `&str`/`AsRef<str>` (empty WJ formal_param_types + Reference(str)
    // + emitted). Detected via empty `formal_param_types`, not `formal_param_type()`
    // (that falls back to `param_types`).
    let challenger_runtime_str_ref = challenger.formal_param_types.is_empty()
        && challenger
            .param_types
            .get(param_idx)
            .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
        && challenger
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            == Some(true);
    if let Some(ref pref) = preferred {
        if !signature_param_shapes_compatible(pref, challenger) {
            if !signature_is_wj_std_stub_or_runtime_qualified(pref) {
                return Some(pref.clone());
            }
            if !signature_is_wj_std_stub_or_runtime_qualified(challenger) {
                return Some(challenger.clone());
            }
        }
        // Mixed defining formals beat importer all-ref stubs. Do not let that
        // also freeze a WJ `strings::join` / `Connection::query` owned-string
        // stub over a runtime-scanned `&str`/`AsRef<str>`.
        if defining_mixed_owned_emission_beats(pref, challenger)
            && !challenger_runtime_str_ref
            && !signature_is_wj_std_stub_or_runtime_qualified(challenger)
        {
            return Some(pref.clone());
        }
    }
    if let Some(ref pref) = preferred {
        // Qualified runtime-std callee beats a same-suffix user homonym at its call site
        // (`csv::write` vs local `pub fn write`). Bare user `join(string, string)` must
        // not inherit `strings::join` `&str` borrowing (wj-url).
        if signature_is_wj_std_stub_or_runtime_qualified(challenger)
            && !signature_is_wj_std_stub_or_runtime_qualified(pref)
            && sig_simple_name(&pref.name) == sig_simple_name(&challenger.name)
            && pref.name != challenger.name
            && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                challenger, param_idx,
            )
        {
            if local_owned_wj_string_api_beats_borrowed_homonym(pref, challenger) {
                return Some(pref.clone());
            }
            return Some(challenger.clone());
        }
        // User-owned API with confirmed WJ formals beats stdlib homonym for *bare* call
        // resolution (`join(base, relative)` must not inherit `strings::join` borrowing).
        if !pref.formal_param_types.is_empty()
            && !signature_is_wj_std_stub_or_runtime_qualified(pref)
            && sig_simple_name(&pref.name) == sig_simple_name(&challenger.name)
            && pref.name != challenger.name
            && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                challenger, param_idx,
            )
            && !signature_is_wj_std_stub_or_runtime_qualified(challenger)
            && !shared_ref_emission_beats(challenger, pref)
        {
            return Some(pref.clone());
        }
    }
    if !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(challenger, param_idx) {
        if let Some(ref pref) = preferred {
            // `&mut self` typing on an analysis stub must not replace a
            // codegen-refreshed owned `String` formal (`Logger::info` emit
            // `[false, false]` vs a Borrowed + MutableReference self leaf).
            if mut_borrow_emission_beats(challenger, pref)
                && !codegen_owned_string_slot_beats_mut_self_stub(pref, param_idx)
            {
                return Some(challenger.clone());
            }
        }
        return preferred;
    }
    let Some(pref) = preferred else {
        return Some(challenger.clone());
    };
    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&pref, param_idx) {
        return Some(pref);
    }
    // Runtime-scanned `&str`/`AsRef<str>` must beat WJ std stubs that recorded owned
    // `String` emission for the same API. Body-converged trait demotions keep a
    // plain WJ `string` formal — those must NOT beat an owned preferred contract
    // (`authenticate(email: string)`).
    if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&pref, param_idx) {
        // Runtime-scanned `&str`/`AsRef<str>` at *this* slot beats WJ owned emission even
        // when preferred recorded mixed `emitted_rust_ref_params` (e.g. `self: &Self` +
        // `sql: String`, or `parts: &Vec` + `delimiter: String`). Matching names alone is
        // not enough — `shared_ref_emission_beats` looks for *any* true flag, so a partial
        // WJ stub can block the runtime challenger (Connection::query, strings::split).
        if challenger_runtime_str_ref
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&pref, param_idx)
        {
            return Some(challenger.clone());
        }
        if challenger_runtime_str_ref && signature_is_wj_std_stub_or_runtime_qualified(&pref) {
            return Some(challenger.clone());
        }
        if shared_ref_emission_beats(challenger, &pref) {
            return Some(challenger.clone());
        }
        return Some(pref);
    }
    if param_is_stale_engine_owned_stub(&pref, param_idx)
        && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(challenger, param_idx)
    {
        return Some(challenger.clone());
    }
    // Prefer a defining-module demotion to `&str`/`&Vec` only when codegen recorded
    // shared-ref emission. Analyzer Borrowed + `&str` on a plain WJ `string` formal
    // (trait methods like `authenticate(email: string)`) must not beat the owned AST
    // contract — otherwise call sites emit `&field` into owned `String` formals.
    // Exception: runtime scanner text refs (above) already returned challenger.
    if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
        &pref, param_idx,
    ) || bare_formal_is_vec_or_map(&pref, param_idx)
    {
        // Do not let body-converged `&str` on the *same* plain WJ formal steal owned
        // trait/user contracts. Only accept challengers that are not also plain-WJ-string
        // formals (runtime / explicit `&str` registry), or that already passed the
        // runtime_str_ref gate above.
        let challenger_codegen_shared = challenger
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            == Some(true);
        let challenger_also_plain_wj_string =
            crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                challenger, param_idx,
            );
        let pref_stale_owned_emission = pref
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            == Some(false)
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&pref, param_idx);
        if challenger_codegen_shared
            && (!challenger_also_plain_wj_string
                || pref_stale_owned_emission
                || pref.emitted_rust_ref_params.is_none()
                || shared_ref_emission_beats(challenger, &pref))
        {
            return Some(challenger.clone());
        }
        return Some(pref);
    }
    Some(pref)
}

/// Prefer a defining-module refresh that demoted a WJ `string` formal to `&str` over a
/// stale early `emitted_rust_ref_params = Some([false, …])` (regression-049 `replay_to_lsn`).
pub(crate) fn prefer_shared_text_ref_signature(
    preferred: Option<FunctionSignature>,
    challenger: Option<&FunctionSignature>,
    param_idx: usize,
) -> Option<FunctionSignature> {
    prefer_shared_ref_signature(preferred, challenger, param_idx)
}
