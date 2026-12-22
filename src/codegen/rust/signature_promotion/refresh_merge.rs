//! Merging the emission facts of a codegen refresh into a registry entry.

use super::emitted_owned_contract::method_registry_reflects_emitted_owned;
use super::param_shapes::signature_param_shapes_compatible;
use super::refresh_ranking::{
    defining_mixed_owned_emission_beats, mut_borrow_emission_beats, shared_ref_emission_beats,
    signature_has_mixed_shared_and_owned_emission,
};
use super::sig_simple_name;
use super::stdlib_homonyms::signature_is_wj_std_stub_or_runtime_qualified;
use crate::analyzer::FunctionSignature;
use crate::parser::Type;

/// Method registry entry was aligned with emitted Rust formals (owned `Key`, etc.)
/// after `refresh_method_registry_from_emitted_formals` — beats stale analyzer borrow.
/// Copy codegen-time `emitted_rust_ref_params` (and aligned param metadata) from an
/// alternate registry entry when call-site resolution picked a stale analysis stub.
fn pick_stronger_codegen_refresh<'a>(
    current: Option<&'a FunctionSignature>,
    candidate: &'a FunctionSignature,
) -> &'a FunctionSignature {
    match current {
        None => candidate,
        // Mixed `[&str, String]` beats importer `[true, true]` even though the stub
        // has more shared-ref flags (`count_true`). Count-true-wins destroyed owned slots.
        Some(cur)
            if signature_has_mixed_shared_and_owned_emission(cur)
                && defining_mixed_owned_emission_beats(cur, candidate) =>
        {
            cur
        }
        Some(cur)
            if signature_has_mixed_shared_and_owned_emission(candidate)
                && defining_mixed_owned_emission_beats(candidate, cur) =>
        {
            candidate
        }
        Some(cur) if shared_ref_emission_beats(candidate, cur) => candidate,
        Some(cur) if shared_ref_emission_beats(cur, candidate) => cur,
        Some(cur) if mut_borrow_emission_beats(candidate, cur) => candidate,
        Some(cur) if mut_borrow_emission_beats(cur, candidate) => cur,
        Some(cur) => {
            let count_true = |sig: &FunctionSignature| {
                sig.emitted_rust_ref_params
                    .as_ref()
                    .map(|flags| flags.iter().filter(|&&f| f).count())
                    .unwrap_or(0)
            };
            if count_true(candidate) > count_true(cur) {
                candidate
            } else {
                cur
            }
        }
    }
}

pub(crate) fn merge_codegen_refresh_metadata(
    into: &mut FunctionSignature,
    from: &FunctionSignature,
) {
    // Distinct functions (`owned_pkg::get` vs foreign `query_get`) must never
    // OR-union emission flags even when param shapes match. Same simple name
    // (`join` vs `strings::join`) still merges when shapes / std-stub rules allow.
    if sig_simple_name(&into.name) != sig_simple_name(&from.name) || !into.may_be_view_of(from) {
        return;
    }
    // Distinct APIs that share a suffix (`join(string, string)` vs `strings::join(Vec, str)`)
    // must not OR-union emission flags. Same-API WJ stub vs runtime `&str` still merges.
    if !signature_param_shapes_compatible(into, from)
        && !signature_is_wj_std_stub_or_runtime_qualified(into)
    {
        return;
    }
    let Some(ref from_flags) = from.emitted_rust_ref_params else {
        return;
    };
    let into_mixed = signature_has_mixed_shared_and_owned_emission(into);
    let from_mixed = signature_has_mixed_shared_and_owned_emission(from);
    // Mixed defining formals (`field: &str`, `value: String`) must not absorb an
    // importer all-ref stub via OR-union (`[true, false] | [true, true]` → `[true, true]`).
    // All-owned WJ stubs vs runtime `&str` still OR-union (not mixed — no shared-ref yet).
    if into_mixed && !defining_mixed_owned_emission_beats(from, into) {
        return;
    }
    let replacing_with_mixed = from_mixed && defining_mixed_owned_emission_beats(from, into);
    // same-shape all-owned refresh must replace stale `emitted[i]=true`
    // instead of OR-union (which permanently poisons owned formals).
    let replacing_with_owned_refresh = signature_param_shapes_compatible(into, from)
        && from_flags.iter().all(|&f| !f)
        && method_registry_reflects_emitted_owned(from)
        && into
            .emitted_rust_ref_params
            .as_ref()
            .is_some_and(|flags| flags.iter().any(|&f| f));
    let prior_flags = into.emitted_rust_ref_params.clone();
    let merged_flags: Vec<bool> = if replacing_with_mixed || replacing_with_owned_refresh {
        from_flags.clone()
    } else {
        match &prior_flags {
            Some(existing) => {
                // Cap OR-union to param arity so flags cannot grow past types.
                let n = into
                    .param_types
                    .len()
                    .max(from.param_types.len())
                    .min(from_flags.len().max(existing.len()));
                let n = n.min(into.param_types.len().max(from.param_types.len()));
                (0..n)
                    .map(|idx| {
                        from_flags.get(idx).copied().unwrap_or(false)
                            || existing.get(idx).copied().unwrap_or(false)
                    })
                    .collect()
            }
            None => from_flags.clone(),
        }
    };
    into.emitted_rust_ref_params = Some(merged_flags);
    let flags = from_flags;
    if let Some(ref string_ref) = from.string_ref_string_formal_params {
        into.string_ref_string_formal_params = Some(string_ref.clone());
    }
    for idx in 0..flags.len().min(into.param_types.len()) {
        match flags.get(idx).copied() {
            Some(false) => {
                // Keep a prior shared-ref unless we are replacing an importer stub
                // with defining-module mixed formals (`[true, true]` → `[true, false]`)
                // or an all-owned refresh.
                if !replacing_with_mixed
                    && !replacing_with_owned_refresh
                    && prior_flags.as_ref().and_then(|f| f.get(idx)).copied() == Some(true)
                {
                    continue;
                }
                // `false` means "not shared `&T`" — either owned or `&mut T`.
                // Prefer `from`'s MutBorrowed / MutableReference over forcing Owned.
                if matches!(
                    from.param_ownership.get(idx),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                ) || matches!(from.param_types.get(idx), Some(Type::MutableReference(_)))
                {
                    if let Some(Type::MutableReference(inner)) = from.param_types.get(idx) {
                        into.param_types[idx] = Type::MutableReference(inner.clone());
                    } else if let Some(formal) = from
                        .formal_param_type(idx)
                        .or_else(|| into.formal_param_type(idx))
                    {
                        let bare = match formal {
                            Type::Reference(inner) | Type::MutableReference(inner) => {
                                inner.as_ref().clone()
                            }
                            other => other.clone(),
                        };
                        into.param_types[idx] = Type::MutableReference(Box::new(bare));
                    }
                    if idx < into.param_ownership.len() {
                        into.param_ownership[idx] = crate::analyzer::OwnershipMode::MutBorrowed;
                    }
                    continue;
                }
                let Some(formal) = into.formal_param_type(idx) else {
                    continue;
                };
                let bare = match formal {
                    Type::Reference(inner) | Type::MutableReference(inner) => *inner.clone(),
                    other => other.clone(),
                };
                if idx < into.param_types.len() {
                    into.param_types[idx] = bare.clone();
                }
                if idx < into.formal_param_types.len() {
                    into.formal_param_types[idx] = bare;
                } else if !into.formal_param_types.is_empty() {
                    into.formal_param_types.push(bare);
                }
                if idx < into.param_ownership.len() {
                    into.param_ownership[idx] = crate::analyzer::OwnershipMode::Owned;
                }
            }
            Some(true) => {
                // Prefer `&String` when the refresh source recorded `@string_ref` / Phase-2.
                let string_ref_formal = from
                    .string_ref_string_formal_params
                    .as_ref()
                    .and_then(|f| f.get(idx).copied())
                    == Some(true)
                    || from.param_types.get(idx).is_some_and(
                        crate::codegen::rust::string_utilities::param_is_rust_string_ref,
                    );
                if string_ref_formal {
                    into.param_types[idx] = Type::Reference(Box::new(Type::String));
                    while into.formal_param_types.len() <= idx {
                        into.formal_param_types.push(Type::String);
                    }
                    if idx < into.formal_param_types.len() {
                        into.formal_param_types[idx] = Type::Reference(Box::new(Type::String));
                    }
                } else if let Some(formal) = into.formal_param_type(idx) {
                    if !matches!(
                        into.param_types.get(idx),
                        Some(Type::Reference(_) | Type::MutableReference(_))
                    ) {
                        into.param_types[idx] = Type::Reference(Box::new(formal.clone()));
                    }
                }
                if idx < into.param_ownership.len() {
                    into.param_ownership[idx] = crate::analyzer::OwnershipMode::Borrowed;
                }
            }
            _ => {}
        }
    }
}

/// Merge codegen refresh metadata from the registry when `into` lacks it or is stale.
pub(crate) fn merge_registry_codegen_refresh_if_present(
    into: &mut FunctionSignature,
    registry: &crate::analyzer::SignatureRegistry,
    keys: &[String],
) {
    let mut best: Option<&FunctionSignature> = None;
    let into_simple = sig_simple_name(&into.name);
    for key in keys {
        let Some(reg) = registry.get_signature(key) else {
            continue;
        };
        if sig_simple_name(&reg.name) != into_simple {
            continue;
        }
        if reg.emitted_rust_ref_params.is_some()
            && (signature_param_shapes_compatible(into, reg)
                || signature_is_wj_std_stub_or_runtime_qualified(into))
        {
            best = Some(pick_stronger_codegen_refresh(best, reg));
        }
    }
    if let Some(simple) = keys
        .last()
        .map(|k| k.rsplit("::").next().unwrap_or(k.as_str()))
    {
        if simple == into_simple {
            if let Some(reg) = registry.find_unique_signature_ending_with(simple) {
                if sig_simple_name(&reg.name) == into_simple
                    && reg.emitted_rust_ref_params.is_some()
                    && (signature_param_shapes_compatible(into, reg)
                        || signature_is_wj_std_stub_or_runtime_qualified(into))
                {
                    best = Some(pick_stronger_codegen_refresh(best, reg));
                }
            }
        }
    }
    if let Some(reg) = best {
        merge_codegen_refresh_metadata(into, reg);
    }
    // Impl-body shared-ref refresh (`emitted_rust_ref_params[i]=true`) must not undo
    // trait AST owned `string` (E0053 / port traits).
    let method = sig_simple_name(&into.name).to_string();
    crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
        registry, &method, into,
    );
}
