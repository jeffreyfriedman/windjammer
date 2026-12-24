//! Registry keys and module paths of a call: import aliases, qualified callees, collisions and suffix matches.

use super::method_for_receiver::{is_type_qualified_associated_call, validate_arg_count};
use super::{has_stale_owned_non_copy_params, signature_is_declaration_stub_like};
use crate::analyzer::{FunctionSignature, SignatureRegistry};
use std::collections::HashMap;

/// Module-qualified user calls (`draw::draw_text`) disambiguate homonyms — keep auto-borrow.
/// Unqualified calls still respect global ownership-collision guards.
pub(crate) fn ownership_collision_blocks_autoborrow(callee_name: &str) -> bool {
    // Any `Module::method` or `Type::method` path is disambiguated — do not strip
    // auto-borrows. Bare `query` still blocks (http::query vs Connection::query).
    !callee_name.contains("::")
}

/// Strip auto-borrow/coercion artifacts when homonym ownership collision forbids them.
pub(crate) fn strip_collision_blocked_call_site_coercions(coerced: &mut String) {
    while coerced.starts_with('&') && !coerced.starts_with("&mut ") {
        *coerced = coerced[1..].to_string();
    }
    crate::codegen::rust::expression_utilities::strip_trailing_clone(coerced);
    if let Some(stripped) = coerced.strip_suffix(".to_string()") {
        *coerced = stripped.to_string();
    }
}

/// `draw::draw_text`-style calls where the qualifier is a user module (not runtime std).
/// Registry lookup key for `use dep::fn as alias` — never bare homonym `alias`.
pub(crate) fn import_alias_registry_lookup_key<'a>(
    callee_name: &'a str,
    import_fn_aliases: &HashMap<String, String>,
) -> (std::borrow::Cow<'a, str>, bool) {
    use std::borrow::Cow;
    if !callee_name.contains("::") {
        if let Some(qualified) = import_fn_aliases.get(callee_name) {
            return (Cow::Owned(qualified.clone()), true);
        }
    }
    (Cow::Borrowed(callee_name), false)
}

/// Defining-module codegen-refresh keys. Renamed import aliases use only the
/// remapped fn (`qs_get` → `wj_querystring::get`) — never a foreign homonym
/// (`query_get`, P3.283 / P3.448). Same-name sibling imports
/// (`json_cors_error` → `http::json_cors_error`) also consult the bare
/// defining-module key that formal-emit refresh writes.
pub(crate) fn codegen_refresh_lookup_keys(
    callee_name: &str,
    remapped: &str,
    import_alias: bool,
    skip_bare_homonym: bool,
) -> Vec<String> {
    if import_alias {
        let simple = remapped.rsplit("::").next().unwrap_or(remapped);
        if simple == callee_name {
            return vec![remapped.to_string(), simple.to_string()];
        }
        return vec![remapped.to_string()];
    }
    if skip_bare_homonym {
        return vec![callee_name.to_string(), remapped.to_string()];
    }
    let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
    vec![
        callee_name.to_string(),
        remapped.to_string(),
        simple.to_string(),
    ]
}

/// `local_sig` is this call's remapped callee — not a foreign fn that shares the
/// import alias (`query_get` → `owned_pkg::get`, never `borrowed_pkg::query_get`).
pub(crate) fn signature_matches_resolved_callee(
    sig: &crate::analyzer::FunctionSignature,
    callee_name: &str,
    resolved_lookup: &str,
) -> bool {
    let sig_simple = sig.name.rsplit("::").next().unwrap_or(sig.name.as_str());
    let lookup_simple = resolved_lookup
        .rsplit("::")
        .next()
        .unwrap_or(resolved_lookup);
    if resolved_lookup != callee_name {
        return sig.name == resolved_lookup || sig_simple == lookup_simple;
    }
    sig.name == callee_name || (!callee_name.contains("::") && sig_simple == callee_name)
}

pub(crate) fn is_lowercase_user_module_qualified_call(callee_name: &str) -> bool {
    callee_name.rsplit_once("::").is_some_and(|(module, _)| {
        module
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase())
            && !crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(module)
    })
}

/// Whether auto-borrow/`&mut` insertion must be skipped for this call.
///
/// Simple-name ownership collisions (e.g. two modules define `draw_text` with
/// different ownership) block auto-borrow even for module-qualified calls like
/// `hud_render::draw_text`. Type-only method-name collisions still honor
/// [`ownership_collision_blocks_autoborrow`] for disambiguated module paths.
pub(crate) fn has_ownership_collision_for_call(
    gen: &crate::codegen::rust::generator::CodeGenerator,
    func_name: &str,
) -> bool {
    if gen.import_fn_alias_map.contains_key(func_name) {
        return false;
    }
    if let Some(qualified) = gen.import_fn_alias_map.get(func_name) {
        return gen.has_explicit_ownership_collision_with_global(qualified);
    }
    if let Some(qualified) = gen.imported_runtime_qualified_callee(func_name) {
        return gen.has_explicit_ownership_collision_with_global(&qualified);
    }
    // `WalSegment::from_bytes` / `Vec::push` — the type prefix disambiguates homonyms;
    // do not block on simple-name method collisions (`from_bytes`, `new`, etc.).
    if is_type_qualified_associated_call(func_name) {
        return gen.has_explicit_ownership_collision_with_global(func_name);
    }
    let simple_name = func_name.rsplit("::").next().unwrap_or(func_name);
    // Module-qualified user paths (`draw::draw_text`) disambiguate homonyms — do not
    // treat bare `draw_text` ownership collision as blocking this call site.
    if ownership_collision_blocks_autoborrow(func_name)
        && gen.has_explicit_ownership_collision_with_global(simple_name)
    {
        return true;
    }
    // Simple-name ownership/type collision (e.g. two modules' `draw_text`) must
    // block auto-borrow for `hud_render::draw_text` as well — check the simple
    // name with the simple-name autoborrow policy, not the module-qualified key
    // (lowercase module prefixes would otherwise skip the guard).
    if (gen.has_collision_with_global(simple_name)
        || gen.has_explicit_ownership_collision_with_global(simple_name))
        && ownership_collision_blocks_autoborrow(simple_name)
    {
        return true;
    }
    (gen.has_collision_with_global(func_name)
        || gen.has_explicit_ownership_collision_with_global(func_name))
        && ownership_collision_blocks_autoborrow(func_name)
}

/// Resolve a call signature from the registry.
///
/// Resolution precedence (each step tried only if previous returned `None`):
///
/// 1. **Exact key** — `registry.get_signature(func_name)`
/// 2. **Receiver-qualified** — `"{receiver_type}::{method}"` (and base-type variant)
/// 3. **Identifier-as-qualifier** — for `Foo::bar()` parsed as `Call(FieldAccess)`,
///    try `"{identifier}::{method}"` when identifier differs from receiver_type
/// 4. **Module alias** — resolve alias, retry with resolved qualifier
/// 5. **Progressive qualification** — for `a::b::c`, try `b::c`, then `c` qualified
/// 6. **Arg-count-validated suffix** — `find_signature_by_name_and_arg_count`
/// 7. **None** — caller handles the no-signature case
///
/// **Key invariant**: bare `get_signature("push")` is NEVER attempted.
/// Shared `::`-segment prefix length between caller module and a registry key.
///
/// Full-module matches (`caller=audio::audio_mixer`, key=`audio::audio_mixer::AudioChannel::new`)
/// score far above sibling-prefix ties (`audio::mixer::…` also shares `audio`).
/// File-stem-only callers (`audio_mixer`) still beat siblings via `::{stem}::` containment.
pub(crate) fn module_path_affinity(caller_module: &str, signature_key: &str) -> usize {
    if caller_module.is_empty() {
        return 0;
    }
    let prefix = format!("{caller_module}::");
    if signature_key.starts_with(&prefix) || signature_key == caller_module {
        return caller_module
            .split("::")
            .filter(|s| !s.is_empty())
            .count()
            .saturating_mul(100);
    }
    // Stem-only fallback: `audio_mixer` matches `…::audio_mixer::Type::method`.
    if !caller_module.contains("::") {
        let needle = format!("::{caller_module}::");
        if signature_key.contains(&needle)
            || signature_key.starts_with(&format!("{caller_module}::"))
        {
            return 50;
        }
    }
    caller_module
        .split("::")
        .zip(signature_key.split("::"))
        .take_while(|(a, b)| a == b)
        .count()
}

pub(crate) fn best_suffix_match_for_caller(
    registry: &SignatureRegistry,
    suffix: &str,
    arg_count: usize,
    caller_module: Option<&str>,
) -> Option<(String, FunctionSignature)> {
    best_module_qualified_suffix_match(registry, suffix, arg_count, caller_module)
}

pub(super) fn best_module_qualified_suffix_match(
    registry: &SignatureRegistry,
    suffix: &str,
    arg_count: usize,
    caller_module: Option<&str>,
) -> Option<(String, FunctionSignature)> {
    let mut best: Option<(String, FunctionSignature, usize, usize, bool)> = None;

    let mut consider = |key: &str, sig: &FunctionSignature| {
        if !key.ends_with(suffix) || !validate_arg_count(sig, arg_count) {
            return;
        }
        let converged =
            !signature_is_declaration_stub_like(sig) && !has_stale_owned_non_copy_params(sig);
        let affinity = caller_module
            .map(|caller| module_path_affinity(caller, key))
            .unwrap_or(0);
        let key_len = key.len();
        let replace =
            best.as_ref()
                .is_none_or(|(_, _, best_affinity, best_len, best_converged)| {
                    if converged && !best_converged {
                        return true;
                    }
                    if converged == *best_converged {
                        return affinity > *best_affinity
                            || (affinity == *best_affinity && key_len > *best_len);
                    }
                    false
                });
        if replace {
            best = Some((key.to_string(), sig.clone(), affinity, key_len, converged));
        }
    };

    // Prefer method-index: suffix is `::{Type}::{method}` or `::{method}` — index by
    // the trailing method segment so we never scan the full registry.
    let method_leaf = suffix
        .rsplit("::")
        .next()
        .unwrap_or(suffix.trim_start_matches(':'));
    // Indexed by bare method leaf — never fall back to a full registry scan
    // (a large downstream application / large multipass hangs).
    for (key, sig) in registry.signatures_matching_suffix(suffix) {
        consider(key, sig);
    }
    if let Some(keys) = registry.method_keys_for(method_leaf) {
        for key in keys {
            if let Some(sig) = registry.get_signature(key) {
                consider(key, sig);
            }
        }
    }
    best.map(|(key, sig, _, _, _)| (key, sig))
}

/// `station_builder::set_if`, not `Vec3::new` or bare `helper`.
pub(crate) fn is_external_module_qualified_call(func_name: &str) -> bool {
    func_name.contains("::") && func_name.chars().next().is_some_and(|c| c.is_lowercase())
}

/// Whether registry refresh for this callee must not consult bare method-name keys.
///
/// Type-qualified associated calls (`ServerResponse::error`) and imported runtime-std
/// module calls (`csv::write`, `strings::join`) are disambiguated by their qualifier.
/// Bare homonyms in the same file (`pub fn write` forwarding to `csv.write`) must not
/// poison the qualified callee's borrow contract.
pub(crate) fn qualified_callee_skips_bare_homonym_lookup(callee_name: &str) -> bool {
    if is_type_qualified_associated_call(callee_name) {
        return true;
    }
    // Rust std paths (`std::thread::spawn`) never consult bare leaf keys.
    if callee_name.starts_with("std::") {
        return true;
    }
    // User crate modules (`draw::draw_text` vs `hud::draw_text`) disambiguate by prefix.
    if is_lowercase_user_module_qualified_call(callee_name) {
        return true;
    }
    // Runtime-std modules (`csv::write`, `thread::spawn` after boundary registration).
    // Use the first path segment only — do not blanket-skip every user `helper::fn`.
    callee_name.rsplit_once("::").is_some_and(|(module, _)| {
        let root = module.split("::").next().unwrap_or(module);
        root.chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(root)
    })
}
