//! Formals written without `&` in Windjammer source: owned user types, vectors and maps.

use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

/// WJ AST declares bare owned non-text formals: non-Copy `Custom(T)`, or container
// `Vec`/`Map` (`extern fn …_ffi(buf: Vec<f64>)` must count as owned
/// so wrappers that forward bare into FFI keep owned formals).
pub(crate) fn wj_ast_bare_owned_non_text_type(t: &Type) -> bool {
    if matches!(t, Type::Reference(_) | Type::MutableReference(_)) {
        return false;
    }
    if crate::codegen::rust::types::is_windjammer_text_type(t) {
        return false;
    }
    use crate::parser::BuiltinContainer::{HashMap, Vec};
    if matches!(t.builtin_container(), Some(Vec | HashMap))
        || matches!(t, Type::Custom(name) if matches!(Type::builtin_container_of_custom_text(name), Some(Vec | HashMap)))
    {
        return true;
    }
    matches!(t, Type::Custom(_)) && !crate::codegen::rust::type_analysis_pure::is_copy_type(t)
}

/// Registry slot still records bare WJ `Custom` in `formal_param_types` (import / AST stub).
pub(crate) fn wj_registry_bare_owned_formal_slot(
    sig: &FunctionSignature,
    param_idx: usize,
) -> bool {
    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, param_idx) {
        return false;
    }
    if sig
        .emitted_rust_ref_params
        .as_ref()
        .and_then(|flags| flags.get(param_idx))
        .copied()
        == Some(true)
    {
        return false;
    }
    // Take/restore and mut-passthrough analyze as MutBorrowed / MutableReference while
    // the WJ AST formal stays bare `Custom` — that is not an owned emit contract.
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::MutBorrowed)
    ) || sig
        .param_types
        .get(param_idx)
        .is_some_and(|t| matches!(t, Type::MutableReference(_)))
    {
        return false;
    }
    sig.formal_param_types
        .get(param_idx)
        .is_some_and(wj_ast_bare_owned_non_text_type)
}

pub(crate) fn bare_formal_is_vec_or_map(sig: &FunctionSignature, param_idx: usize) -> bool {
    let formal_is_container = sig.formal_param_type(param_idx).is_some_and(|t| {
        if matches!(t, Type::Reference(_) | Type::MutableReference(_)) {
            return false;
        }
        t.builtin_container().is_some()
    });
    if !formal_is_container {
        return false;
    }
    // Analyzer MutBorrowed is `&mut Vec` / `&mut Map` at call sites (BT SCC),
    // not an owned container slot. Same rule as `bare_formal_is_owned_user_type`.
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::MutBorrowed)
    ) {
        return false;
    }
    // Analyzer Borrowed without an explicit owned-emission slot is `&Vec` / `&Map`
    // (cross-file `check_collisions(walls)` → `&walls`). Explicit `emitted=false`
    // keeps the owned-container slot (P3.589 `data: Vec<u8>`).
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Borrowed)
    ) && sig
        .emitted_rust_ref_params
        .as_ref()
        .and_then(|flags| flags.get(param_idx))
        .copied()
        != Some(false)
    {
        return false;
    }
    // Bare WJ `Vec`/`Map` AST formals emit owned containers unless codegen confirmed `&Vec`
    // Stale analyzer `Reference(Vec)` in `param_types` must not deny the slot —
    // that previously forced call-site `&items` into owned `contains(items: Vec)`.
    sig.emitted_rust_ref_params
        .as_ref()
        .and_then(|flags| flags.get(param_idx))
        .copied()
        != Some(true)
}

/// Bare WJ user `Custom` formals that emit owned Rust params (not `&T` / `&str`).
pub(crate) fn bare_formal_is_owned_user_type(sig: &FunctionSignature, param_idx: usize) -> bool {
    // Do NOT call `callee_emits_shared_rust_ref_param` here — it calls
    // `emitted_owned_arg_contract`, which calls this helper (infinite recursion on
    // MutBorrowed collision stubs without `emitted_rust_ref_params`).
    if let Some(ref flags) = sig.emitted_rust_ref_params {
        if flags.get(param_idx).copied().unwrap_or(false) {
            return false;
        }
    }
    // Analyzer MutBorrowed is `&mut T` (apply_rotation / fill_grid), not an owned
    // user-type formal. Owned `mut deps: AppDeps` syncs to Owned after emission.
    if matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::MutBorrowed)
    ) {
        return false;
    }
    if sig
        .param_types
        .get(param_idx)
        .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
    {
        return false;
    }
    let is_bare_custom = |t: &Type| {
        matches!(t, Type::Custom(_)) && !crate::codegen::rust::types::is_windjammer_text_type(t)
    };
    // Live / tip-cluster call sites often fill `param_types` before `formal_param_types`
    // (`BakeoffRun` slots) — treat bare Custom in either slot as owned user type.
    sig.formal_param_type(param_idx).is_some_and(is_bare_custom)
        || sig.param_types.get(param_idx).is_some_and(is_bare_custom)
}
