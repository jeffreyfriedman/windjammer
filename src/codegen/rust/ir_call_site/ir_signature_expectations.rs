//! IR signature expectations: shared, mutable and owned contracts of callee args, and preregistered free-function sync.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::Type;

impl<'ast> CodeGenerator<'ast> {
    pub(crate) fn ir_sig_arg_expects_shared_borrow(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        // Same-file preregister (`query: String`) beats a stale Borrowed/Reference
        // stub that would re-prefix `&query` into an owned formal (notes-api).
        if self.preregistered_free_call_arg_emits_owned(&sig.name, arg_index) {
            return false;
        }
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string_for_call_arg(
            sig, arg_index,
        ) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
        {
            return false;
        }
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(false)
        {
            return false;
        }
        if let Some(bare) = sig
            .formal_param_type(pidx)
            .or_else(|| sig.param_types.get(pidx))
            .map(|t| match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            })
        {
            // Copy aggregates without confirmed shared-ref emission usually stay owned
            // (Lsn). Defer to the signature bridge so analyzer-Borrowed bare Custom that
            // the bridge still marks Ref (DenseCsr; also when field layout is
            // unknown and `is_type_copy` is a false positive) is not demoted to Identity.
            if self.is_type_copy(bare)
                && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
            {
                return crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx);
            }
        }
        // Prefer the emit-aware oracle (Owned Copy / usize) over bridge-only
        // `safety_type` Ref — prevents `&item.quantity` into `quantity: i32`.
        crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(sig, pidx)
    }


    pub(super) fn ir_callee_arg_expects_shared_borrow(
        &self,
        registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        user_arg_count: Option<usize>,
        local_sig: Option<&crate::analyzer::FunctionSignature>,
    ) -> bool {
        let lookup_callee = self.signature_lookup_callee_name(callee_name);
        let lookup = lookup_callee.as_ref();
        // Preregistered tables are keyed by bare import alias (`glob_filter`), not qualified lookup.
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index) {
            return true;
        }
        if lookup != callee_name
            && self.preregistered_free_call_arg_expects_borrow(lookup, arg_index)
        {
            return true;
        }
        if self.preregistered_free_call_arg_emits_owned(callee_name, arg_index) {
            return false;
        }
        if lookup != callee_name && self.preregistered_free_call_arg_emits_owned(lookup, arg_index)
        {
            return false;
        }
        // Prefer emitted owned contracts over stale Borrowed analyzer/global stubs.
        if let Some(sig) = local_sig {
            if crate::codegen::rust::call_signature_resolution::signature_matches_resolved_callee(
                sig,
                callee_name,
                lookup,
            ) {
                if self.ir_callee_arg_emits_owned_contract(
                    registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(sig),
                ) {
                    return false;
                }
                return self.ir_sig_arg_expects_shared_borrow(sig, arg_index);
            }
        }
        if self.ir_callee_arg_emits_owned_contract(
            registry,
            callee_name,
            arg_index,
            user_arg_count,
            None,
        ) {
            return false;
        }
        if let Some(sig) = registry.get_signature(lookup) {
            if self.ir_sig_arg_expects_shared_borrow(sig, arg_index) {
                return true;
            }
        }
        if let Some(global) = self.global_signature_registry.as_ref() {
            if let Some(sig) = global.get_signature(lookup) {
                if self.ir_sig_arg_expects_shared_borrow(sig, arg_index) {
                    return true;
                }
            }
            // Qualified callees must not fall back to bare simple-name globals
            // (homonym ownership from a different module).
            if !lookup.contains("::")
                && global
                    .lookup_method(lookup)
                    .is_some_and(|sig| self.ir_sig_arg_expects_shared_borrow(sig, arg_index))
            {
                return true;
            }
        }
        if !lookup.contains("::")
            && registry
                .lookup_method(lookup)
                .is_some_and(|sig| self.ir_sig_arg_expects_shared_borrow(sig, arg_index))
        {
            return true;
        }
        if let Some((rt, method)) = lookup.rsplit_once("::") {
            let arg_count = user_arg_count.unwrap_or(arg_index + 1);
            if self.method_registry_arg_expects_shared_borrow(rt, method, arg_index, arg_count) {
                return true;
            }
        }
        false
    }


    /// True when any resolved signature emits an owned (non-`&T`) formal for this arg.
    pub(in crate::codegen::rust) fn ir_callee_arg_emits_owned_contract(
        &self,
        registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        user_arg_count: Option<usize>,
        local_sig: Option<&crate::analyzer::FunctionSignature>,
    ) -> bool {
        let lookup_callee = self.signature_lookup_callee_name(callee_name);
        let lookup = lookup_callee.as_ref();
        // Codegen-confirmed `&T` formals beat stale analyzer Owned on bare Custom
        // (`ensure_schema(conn: &Connection)` vs WJ `conn: db::Connection`).
        if self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
            || self.preregistered_free_call_arg_expects_borrow(lookup, arg_index)
        {
            return false;
        }
        if self.preregistered_free_call_arg_emits_owned(lookup, arg_index) {
            return true;
        }
        let check = |sig: &crate::analyzer::FunctionSignature| {
            Self::sig_arg_confirms_owned_emission(sig, arg_index)
        };
        // Call-resolved signatures are authoritative only when they match this callee.
        // Enclosing-fn homonyms (`pub fn write` while lowering `csv.write`) must not win.
        if let Some(sig) = local_sig {
            if crate::codegen::rust::call_signature_resolution::signature_matches_resolved_callee(
                sig,
                callee_name,
                lookup,
            ) {
                return check(sig);
            }
        }
        if registry.get_signature(lookup).is_some_and(check) {
            return true;
        }
        if self
            .global_signature_registry
            .as_ref()
            .is_some_and(|g| g.get_signature(lookup).is_some_and(check))
        {
            return true;
        }
        // Imported bare calls (`use crate::html::escape_html` → `escape_html(...)`) register
        // as `html::escape_html` — suffix lookup for unqualified callees only.
        if !lookup.contains("::") && registry.lookup_method(lookup).is_some_and(check) {
            return true;
        }
        if !lookup.contains("::")
            && self
                .global_signature_registry
                .as_ref()
                .is_some_and(|g| g.lookup_method(lookup).is_some_and(check))
            {
                return true;
            }
        if let Some((rt, method)) = callee_name.rsplit_once("::") {
            let arg_count = user_arg_count.unwrap_or(arg_index + 1);
            if let Some(sig) = self.resolve_method_function_signature(rt, method, arg_count) {
                if check(&sig) {
                    return true;
                }
            }
        }
        false
    }


    pub(super) fn ir_sig_arg_expects_mut_borrow(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        // P3.518: source-level `query: string` emits `query: String`. Stale
        // analyzer MutBorrowed (dispatch generated before the free fn) must
        // not force `&mut query` into that owned formal.
        if crate::ir::formal_predicates::formal_is_plain_windjammer_string(sig, pidx) {
            return false;
        }
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return false;
        }
        // Stale analyzer `MutableReference` on owned Copy aggregate formals (trait
        // `set_camera(camera: CameraData)`) must not force `&mut` at call sites when
        // defining-module emission kept an owned formal (no `function_emitted_mut_arg_indices` slot).
        // Live MutBorrowed (`apply_rotation(t: Transform)` → `t: &mut Transform`) must
        // still expect mut-borrow even before mut-index / MutableReference sync.
        if sig.formal_param_type(pidx).is_some_and(|formal| {
            !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
                && self.is_type_copy(formal)
                && !crate::type_classification::is_copy_pass_by_value_formal(formal)
        }) {
            let simple = sig.name.rsplit("::").next().unwrap_or(sig.name.as_str());
            let defining_module_emits_mut = self
                .function_emitted_mut_arg_indices
                .get(&sig.name)
                .or_else(|| self.function_emitted_mut_arg_indices.get(simple))
                .is_some_and(|indices| indices.contains(&arg_index));
            if !defining_module_emits_mut
                && !matches!(
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                        sig, pidx,
                    ),
                    crate::analyzer::OwnershipMode::MutBorrowed,
                )
            {
                return false;
            }
        }
        // Stale analyzer `MutableReference` on bare non-Copy Custom formals (MemoryEngine::put Key)
        // must not force `&mut` when defining-module emission did not record mut.
        if sig.formal_param_type(pidx).is_some_and(|formal| {
            matches!(formal, Type::Custom(_))
                && !self.is_type_copy(formal)
                && !matches!(formal, Type::Reference(_) | Type::MutableReference(_))
        }) {
            let simple = sig.name.rsplit("::").next().unwrap_or(sig.name.as_str());
            let defining_module_emits_mut = self
                .function_emitted_mut_arg_indices
                .get(&sig.name)
                .or_else(|| self.function_emitted_mut_arg_indices.get(simple))
                .is_some_and(|indices| indices.contains(&arg_index));
            if !defining_module_emits_mut
                && matches!(sig.param_types.get(pidx), Some(Type::MutableReference(_)))
            {
                return false;
            }
        }
        sig.param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
            || matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                    sig, arg_index,
                ),
                crate::analyzer::OwnershipMode::MutBorrowed,
            )
    }


    pub(in crate::codegen::rust) fn ir_callee_arg_expects_mut_borrow(
        &self,
        registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        user_arg_count: Option<usize>,
        local_sig: Option<&crate::analyzer::FunctionSignature>,
    ) -> bool {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let string_owned = |sig: &crate::analyzer::FunctionSignature| {
            crate::ir::formal_predicates::formal_is_plain_windjammer_string_for_call_arg(
                sig, arg_index,
            )
        };
        if local_sig.is_some_and(string_owned)
            || registry
                .get_signature(callee_name)
                .is_some_and(string_owned)
            || registry.get_signature(simple).is_some_and(string_owned)
            || self.global_signature_registry.as_ref().is_some_and(|g| {
                g.get_signature(callee_name).is_some_and(string_owned)
                    || g.get_signature(simple).is_some_and(string_owned)
            })
        {
            return false;
        }
        // Runtime-std `module::fn` is a free function. Bare `to_string` / `Type::method`
        // homonyms must not invent MutBorrowed on the user arg (`json::to_string`).
        let runtime_std_free_fn =
            crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(callee_name)
                && callee_name.contains("::");
        // Field-forward / defining-module owned Custom formals never ask for `&mut`.
        let owned_from = |sig: &crate::analyzer::FunctionSignature| {
            let pidx = sig.arg_param_index(arg_index);
            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx)
                || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    sig, pidx,
                )
                || matches!(
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                        sig, arg_index,
                    ),
                    crate::analyzer::OwnershipMode::Owned,
                )
        };
        if local_sig.is_some_and(owned_from)
            || registry.get_signature(callee_name).is_some_and(owned_from)
            || registry.get_signature(simple).is_some_and(owned_from)
            || self.global_signature_registry.as_ref().is_some_and(|g| {
                g.get_signature(callee_name).is_some_and(owned_from)
                    || g.get_signature(simple).is_some_and(owned_from)
            })
        {
            return false;
        }
        if self
            .function_emitted_mut_arg_indices
            .get(callee_name)
            .or_else(|| {
                local_sig
                    .filter(|s| s.name.contains("::"))
                    .and_then(|s| self.function_emitted_mut_arg_indices.get(&s.name))
            })
            .is_some_and(|indices| indices.contains(&arg_index))
        {
            // Stale multipass slots can linger; prefer emitted owned contract.
            let owned_emitted = local_sig
                .map(|sig| {
                    let pidx = sig.arg_param_index(arg_index);
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx)
                })
                .or_else(|| {
                    registry.get_signature(callee_name).map(|sig| {
                        let pidx = sig.arg_param_index(arg_index);
                        crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            sig, pidx,
                        )
                    })
                })
                .unwrap_or(false);
            if !owned_emitted {
                return true;
            }
        }
        if let Some(sig) = local_sig {
            if self.ir_sig_arg_expects_mut_borrow(sig, arg_index) {
                return true;
            }
        }
        if let Some(sig) = registry.get_signature(callee_name) {
            if self.ir_sig_arg_expects_mut_borrow(sig, arg_index) {
                return true;
            }
        }
        if let Some(global) = self.global_signature_registry.as_ref() {
            let keys: &[&str] = if runtime_std_free_fn {
                &[callee_name]
            } else {
                &[callee_name, simple]
            };
            for key in keys {
                if let Some(sig) = global.get_signature(key) {
                    if self.ir_sig_arg_expects_mut_borrow(sig, arg_index) {
                        return true;
                    }
                }
            }
        }
        if !runtime_std_free_fn {
            if let Some((rt, method)) = callee_name.rsplit_once("::") {
                let arg_count = user_arg_count.unwrap_or(arg_index + 1);
                if let Some(sig) = self.resolve_method_function_signature(rt, method, arg_count) {
                    if self.ir_sig_arg_expects_mut_borrow(&sig, arg_index) {
                        return true;
                    }
                }
            }
        }
        false
    }


    /// Same-file preregistered Rust formals beat stale homonym borrow metadata on `sig`
    /// (`join(base, relative)` vs `strings::join` scanner baseline).
    pub(in crate::codegen::rust) fn sync_call_sig_from_preregistered_free_fn_emission(
        &self,
        callee_name: &str,
        sig: &mut crate::analyzer::FunctionSignature,
    ) {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let Some(formals) = [callee_name, simple]
            .iter()
            .find_map(|key| self.preregistered_free_function_emitted_params.get(*key))
        else {
            return;
        };
        let mut emitted_flags = sig
            .emitted_rust_ref_params
            .clone()
            .unwrap_or_else(|| vec![false; sig.param_ownership.len()]);
        while emitted_flags.len() < sig.param_ownership.len() {
            emitted_flags.push(false);
        }
        for (arg_index, formal) in formals.iter().enumerate() {
            let pidx = sig.arg_param_index(arg_index);
            if pidx >= sig.param_ownership.len() {
                continue;
            }
            let emitted_mut = formal.contains(": &mut ") || formal.contains(": &'a mut ");
            let shared = (formal.contains(": &") || formal.contains(": &'a ")) && !emitted_mut;
            emitted_flags[pidx] = shared;
            if emitted_mut {
                // `t: &mut Transform` is a live mut-borrow formal, not owned `mut t: T`.
                sig.param_ownership[pidx] = crate::analyzer::OwnershipMode::MutBorrowed;
                if let Some(ty) = sig
                    .formal_param_type(pidx)
                    .or_else(|| sig.param_types.get(pidx))
                    .cloned()
                {
                    let bare = match &ty {
                        crate::parser::Type::Reference(inner)
                        | crate::parser::Type::MutableReference(inner) => inner.as_ref().clone(),
                        other => other.clone(),
                    };
                    let mut_ty = crate::parser::Type::MutableReference(Box::new(bare.clone()));
                    sig.param_types[pidx] = mut_ty.clone();
                    while sig.formal_param_types.len() <= pidx {
                        sig.formal_param_types.push(bare.clone());
                    }
                    sig.formal_param_types[pidx] = mut_ty;
                }
            } else if shared {
                sig.param_ownership[pidx] = crate::analyzer::OwnershipMode::Borrowed;
                if crate::codegen::rust::types::is_windjammer_text_type(
                    sig.formal_param_type(pidx)
                        .or_else(|| sig.param_types.get(pidx))
                        .unwrap_or(&crate::parser::Type::String),
                ) && (formal.contains(": &str") || formal.ends_with(": &str"))
                {
                    sig.param_types[pidx] = crate::parser::Type::Reference(Box::new(
                        crate::parser::Type::Custom("str".into()),
                    ));
                } else if let Some(bare) = sig
                    .formal_param_type(pidx)
                    .or_else(|| sig.param_types.get(pidx))
                    .map(|t| match t {
                        crate::parser::Type::Reference(inner)
                        | crate::parser::Type::MutableReference(inner) => inner.as_ref().clone(),
                        other => other.clone(),
                    })
                {
                    sig.param_types[pidx] = crate::parser::Type::Reference(Box::new(bare));
                }
            } else {
                sig.param_ownership[pidx] = crate::analyzer::OwnershipMode::Owned;
                if let Some(ty) = sig
                    .formal_param_type(pidx)
                    .or_else(|| sig.param_types.get(pidx))
                    .cloned()
                {
                    let bare = match &ty {
                        crate::parser::Type::Reference(inner)
                        | crate::parser::Type::MutableReference(inner) => inner.as_ref().clone(),
                        other => other.clone(),
                    };
                    sig.param_types[pidx] = bare.clone();
                    while sig.formal_param_types.len() <= pidx {
                        sig.formal_param_types.push(bare.clone());
                    }
                    sig.formal_param_types[pidx] = bare;
                }
            }
        }
        sig.emitted_rust_ref_params = Some(emitted_flags);
    }
}
