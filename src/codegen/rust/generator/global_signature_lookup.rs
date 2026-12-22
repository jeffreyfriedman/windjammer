//! Signature lookups that merge the per-file registry with the cross-file one.

use super::CodeGenerator;
use crate::analyzer::*;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Seed mut-arg indices from prior files' codegen refresh (cross-file `&mut` call sites).
    pub fn merge_function_emitted_mut_arg_indices(
        &mut self,
        indices: &std::collections::HashMap<String, std::collections::HashSet<usize>>,
    ) {
        for (name, set) in indices {
            self.function_emitted_mut_arg_indices
                .entry(name.clone())
                .or_default()
                .extend(set.iter().copied());
        }
    }

    pub(crate) fn global_signature_for_function(
        &self,
        func: &FunctionDecl<'ast>,
    ) -> Option<&crate::analyzer::FunctionSignature> {
        let global = self.global_signature_registry.as_ref()?;
        // Free functions must not inherit a method homonym registered under the bare
        // name (`AuthApp::dispatch` → bare `dispatch`). MutBorrowed self would demote
        // the free formal (`req: &mut ServerRequest`) and call site (`dispatch(&mut req)`).
        let free_fn = !func.parameters.iter().any(|p| p.name == "self");
        let sig_ok =
            |sig: &crate::analyzer::FunctionSignature| !(free_fn && sig.has_self_receiver_slot());
        // A method is keyed by its type (`ReverbZone::contains`): the bare or module key `contains` names another
        // declaration (a free function, a std `contains(&T)`, another type's method), never this one.
        let name = match func.parent_type.as_deref() {
            Some(ty) => format!("{}::{}", ty.split('<').next().unwrap_or(ty), func.name),
            None => func.name.clone(),
        };
        if let Some(root) = self.library_source_root.as_ref() {
            if let Some(module) =
                crate::analyzer::type_collector::wj_file_to_module_path(root, &self.current_wj_file)
            {
                let path = module.join("::");
                if let Some(sig) = global
                    .get_signature(&format!("{path}::{name}"))
                    .filter(|s| sig_ok(s))
                {
                    return Some(sig);
                }
            }
        }
        if let Some(stem) = self.current_wj_file.file_stem() {
            let stem = stem.to_string_lossy();
            if !stem.is_empty() {
                if let Some(sig) = global
                    .get_signature(&format!("{stem}::{name}"))
                    .filter(|s| sig_ok(s))
                {
                    return Some(sig);
                }
            }
        }
        // Module-qualified keys win; the bare name is a homonym across modules (`a::show` vs `b::show`).
        global.get_signature(&name).filter(|s| sig_ok(s))
    }

    /// Multipass global registry recorded shared-ref emission for this formal (bare-pass scan).
    pub(crate) fn multipass_global_ref_formal_demoted(
        &self,
        func: &FunctionDecl<'ast>,
        param_idx: usize,
    ) -> bool {
        if self.library_source_root.is_none() {
            return false;
        }
        let Some(sig) = self.global_signature_for_function(func) else {
            return false;
        };
        if sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            == Some(true)
        {
            return true;
        }
        // bare-pass sibling demotion for non-Copy custom structs records
        // MutBorrowed + `MutableReference(T)` without setting shared-ref emission flags.
        matches!(
            sig.param_ownership.get(param_idx),
            Some(crate::analyzer::OwnershipMode::MutBorrowed)
        ) && sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| matches!(t, crate::parser::Type::MutableReference(_)))
    }

    pub(in crate::codegen::rust) fn refresh_call_site_signature_for_arg(
        &self,
        initial: Option<FunctionSignature>,
        callee_name: &str,
        arg_index: usize,
    ) -> Option<FunctionSignature> {
        let mut sig =
            crate::codegen::rust::signature_promotion::refresh_call_site_signature_for_arg(
                initial,
                callee_name,
                arg_index,
                self.global_signature_registry.as_deref(),
                &self.signature_registry,
                &self.import_fn_alias_map,
            )?;
        // Same-file demotion (`encode_line(todo: Todo)` → `todo: &Todo`) lives on
        // preregistered emitted formals, not the AST/registry signature. Write it
        // back so IR expected + force_owned see Ref, not a stale owned Custom.
        if !crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
            callee_name,
        ) {
            self.sync_call_sig_from_preregistered_free_fn_emission(callee_name, &mut sig);
        }
        Some(sig)
    }

    pub(crate) fn get_signature_with_global(&self, name: &str) -> Option<&FunctionSignature> {
        let lookup = self.signature_lookup_callee_name(name);
        let name = lookup.as_ref();
        let local = self.signature_registry.get_signature(name);
        let global = self
            .global_signature_registry
            .as_ref()
            .and_then(|g| g.get_signature(name));
        match (local, global) {
            (Some(l), Some(g))
                if !crate::codegen::rust::signature_promotion::signature_param_shapes_compatible(
                    l, g,
                ) && !crate::codegen::rust::signature_promotion::signature_is_wj_std_stub_or_runtime_qualified(
                    l,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                    g, l,
                ) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                    l, g,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g)) if g.emitted_rust_ref_params.is_some()
                && l.emitted_rust_ref_params.is_none() =>
            {
                Some(g)
            }
            (Some(l), Some(g)) if l.emitted_rust_ref_params.is_some()
                && g.emitted_rust_ref_params.is_none() =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                    g, l,
                ) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                    l, g,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::shared_ref_emission_beats(g, l) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::shared_ref_emission_beats(l, g) =>
            {
                Some(l)
            }
            // Field-forward restore / AST-owned Custom beats stale MutBorrowed analysis.
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::owned_custom_beats_stale_mut_borrow(
                    g, l,
                ) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::owned_custom_beats_stale_mut_borrow(
                    l, g,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::mut_borrow_emission_beats(g, l) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::mut_borrow_emission_beats(l, g) =>
            {
                Some(l)
            }
            (Some(l), _) => Some(l),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        }
    }

    pub(crate) fn find_method_on_receiver_with_global(
        &self,
        type_name: &str,
        method: &str,
        arg_count: usize,
    ) -> Option<&FunctionSignature> {
        if let Some(sig) = self
            .signature_registry
            .find_method_on_receiver_type(type_name, method, arg_count)
        {
            return Some(sig);
        }
        self.global_signature_registry
            .as_ref()
            .and_then(|g| g.find_method_on_receiver_type(type_name, method, arg_count))
    }

    /// Whether converged registry metadata expects `&T` for a method argument.
    pub(crate) fn method_registry_arg_expects_shared_borrow(
        &self,
        receiver_type: &str,
        method: &str,
        arg_index: usize,
        user_arg_count: usize,
    ) -> bool {
        let Some(sig) =
            self.resolve_method_function_signature(receiver_type, method, user_arg_count)
        else {
            return false;
        };
        let pidx = sig.arg_param_index(arg_index);
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&sig, pidx) {
            return false;
        }
        if sig.formal_param_type(pidx).is_some_and(|t| {
            !matches!(
                t,
                crate::parser::Type::Reference(_) | crate::parser::Type::MutableReference(_)
            ) && crate::type_classification::is_copy_pass_by_value_formal(t)
        }) {
            return false;
        }
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, pidx)
    }

    pub(crate) fn find_signature_by_name_and_arg_count_with_global(
        &self,
        name: &str,
        arg_count: usize,
    ) -> Option<&FunctionSignature> {
        let local = self
            .signature_registry
            .find_signature_by_name_and_arg_count(name, arg_count);
        let global = self
            .global_signature_registry
            .as_ref()
            .and_then(|g| g.find_signature_by_name_and_arg_count(name, arg_count));
        // Same refresh preference as `get_signature_with_global`: defining-module
        // owned emission must beat importer analysis stubs (create→post AppDeps).
        match (local, global) {
            (Some(l), Some(g))
                if !crate::codegen::rust::signature_promotion::signature_param_shapes_compatible(
                    l, g,
                ) && !crate::codegen::rust::signature_promotion::signature_is_wj_std_stub_or_runtime_qualified(
                    l,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                    g, l,
                ) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                    l, g,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if g.emitted_rust_ref_params.is_some() && l.emitted_rust_ref_params.is_none() =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if l.emitted_rust_ref_params.is_some() && g.emitted_rust_ref_params.is_none() =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                    g, l,
                ) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                    l, g,
                ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if !crate::codegen::rust::signature_promotion::signature_is_wj_std_stub_or_runtime_qualified(
                    l,
                )
                    && !l.formal_param_types.is_empty()
                    && crate::codegen::rust::signature_promotion::method_registry_reflects_emitted_owned(
                        l,
                    )
                    && crate::codegen::rust::signature_promotion::signature_is_wj_std_stub_or_runtime_qualified(
                        g,
                    ) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::shared_ref_emission_beats(g, l) =>
            {
                Some(g)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::shared_ref_emission_beats(l, g) =>
            {
                Some(l)
            }
            (Some(l), Some(g))
                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(g, 0)
                    && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(l, 0) =>
            {
                Some(g)
            }
            (Some(l), _) => Some(l),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        }
    }

    pub(crate) fn global_signature_registry(&self) -> Option<&SignatureRegistry> {
        self.global_signature_registry.as_deref()
    }

    pub(in crate::codegen::rust) fn mc_method_param_expects_owned_string_from_global(
        &self,
        object: &Expression<'_>,
        method: &str,
        arg_idx: usize,
        arg_count: usize,
    ) -> bool {
        let Some(type_name) = self.infer_type_name(object) else {
            return false;
        };
        let Some(global) = self.global_signature_registry.as_ref() else {
            return false;
        };
        let qualified = format!("{type_name}::{method}");
        let Some(sig) = global.get_signature(&qualified) else {
            return false;
        };
        if !crate::codegen::rust::call_signature_resolution::validate_arg_count(sig, arg_count) {
            return false;
        }
        let idx = sig.arg_param_index(arg_idx);
        matches!(
            crate::codegen::rust::call_signature_resolution::effective_param_ownership(sig, idx),
            crate::analyzer::OwnershipMode::Owned,
        ) && sig.formal_param_type(idx).is_some_and(|t| {
            !matches!(
                t,
                crate::parser::Type::Reference(_) | crate::parser::Type::MutableReference(_)
            ) && crate::codegen::rust::types::is_windjammer_text_type(t)
        })
    }

    /// Resolve `Type::method` for call-site borrow lowering (Self:: and instance calls).
    pub(in crate::codegen::rust) fn lookup_method_signature_on_receiver_type(
        &self,
        receiver_type: &str,
        method: &str,
        arg_count: usize,
    ) -> Option<crate::analyzer::FunctionSignature> {
        use crate::codegen::rust::call_signature_resolution::{
            accept_method_resolution_for_receiver, validate_arg_count,
        };

        let caller_module = self.current_caller_module_path();

        // module-qualified registry keys + caller affinity BEFORE the leaf-name
        // `method_signatures_by_type` map. That map collapses sibling types that share a
        // leaf (`audio::mixer::AudioChannel` vs `audio::audio_mixer::AudioChannel`) into
        // one entry — last writer wins and poisons `Type::new` formals.
        if let Some(resolved) =
            crate::codegen::rust::call_signature_resolution::resolve_method_for_call_site_in_module(
                &self.signature_registry,
                self.global_signature_registry.as_deref(),
                receiver_type,
                method,
                arg_count,
                caller_module.as_deref(),
            )
        {
            if accept_method_resolution_for_receiver(&resolved, receiver_type, method) {
                return Some(resolved.sig);
            }
        }

        // Prefer signatures registered during codegen (analyzed ownership/types) over
        // declaration stubs in the registry (often all-Owned before convergence).
        if let Some(ms) = self.lookup_method_signature(receiver_type, method) {
            let sig = ms.to_function_signature();
            if validate_arg_count(&sig, arg_count) {
                return Some(sig);
            }
        }

        if self.global_signature_registry.is_none() {
            let qualified = format!("{receiver_type}::{method}");
            if let Some(resolved) =
                self.resolve_call_signature_with_global(&qualified, Some(receiver_type), arg_count)
            {
                if accept_method_resolution_for_receiver(&resolved, receiver_type, method) {
                    return Some(resolved.sig);
                }
            }
        }

        if let Some(sig) =
            self.signature_registry
                .find_method_on_receiver_type(receiver_type, method, arg_count)
        {
            return Some(sig.clone());
        }
        if let Some(global) = &self.global_signature_registry {
            if let Some(sig) = global.find_method_on_receiver_type(receiver_type, method, arg_count)
            {
                return Some(sig.clone());
            }
        }

        // Module-path qualified keys from library multipass (e.g. `foo::Type::method`).
        // Prefer caller-module affinity over first-match (dual AudioChannel).
        let suffix = format!("::{receiver_type}::{method}");
        if let Some((_key, sig)) =
            crate::codegen::rust::call_signature_resolution::best_suffix_match_for_caller(
                &self.signature_registry,
                &suffix,
                arg_count,
                caller_module.as_deref(),
            )
        {
            return Some(sig);
        }
        if let Some(global) = &self.global_signature_registry {
            if let Some((_key, sig)) =
                crate::codegen::rust::call_signature_resolution::best_suffix_match_for_caller(
                    global,
                    &suffix,
                    arg_count,
                    caller_module.as_deref(),
                )
            {
                return Some(sig);
            }
        }
        None
    }

    pub(crate) fn has_collision_with_global(&self, name: &str) -> bool {
        self.signature_registry.has_collision(name)
            || self
                .global_signature_registry
                .as_ref()
                .is_some_and(|g| g.has_collision(name))
    }

    /// Narrower collision check: only explicit ownership_collision_keys, avoiding
    /// false positives from `has_method_name_collision` on common names like "get".
    pub(crate) fn has_explicit_ownership_collision_with_global(&self, name: &str) -> bool {
        self.signature_registry
            .has_explicit_ownership_collision(name)
            || self
                .global_signature_registry
                .as_ref()
                .is_some_and(|g| g.has_explicit_ownership_collision(name))
    }

    pub(crate) fn should_skip_int_to_float_auto_cast_with_global(
        &self,
        type_name: Option<&str>,
        method: &str,
        qualified_key: Option<&str>,
    ) -> bool {
        if self.signature_registry.should_skip_int_to_float_auto_cast(
            type_name,
            method,
            qualified_key,
        ) {
            return true;
        }
        self.global_signature_registry
            .as_ref()
            .is_some_and(|g| g.should_skip_int_to_float_auto_cast(type_name, method, qualified_key))
    }
}
