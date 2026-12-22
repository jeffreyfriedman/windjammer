//! Method signatures by receiver type, and the type of a receiver expression.

use super::CodeGenerator;
use super::MethodSignature;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Look up a method signature by receiver type and method name
    /// This is the PROPER way to determine parameter types/ownership
    /// REPLACES all hard-coded method name heuristics ("push", "has_item", etc.)
    pub fn lookup_method_signature(
        &self,
        receiver_type: &str,
        method_name: &str,
    ) -> Option<&MethodSignature> {
        // First check user-defined methods (populated during function generation)
        if let Some(methods) = self.method_signatures_by_type.get(receiver_type) {
            if let Some(sig) = methods.get(method_name) {
                return Some(sig);
            }
        }

        // Try leaf type name for cross-crate qualified types (e.g. "engine::bt::BehaviorTree" → "BehaviorTree")
        let leaf = receiver_type.rsplit("::").next().unwrap_or(receiver_type);
        if leaf != receiver_type {
            if let Some(methods) = self.method_signatures_by_type.get(leaf) {
                if let Some(sig) = methods.get(method_name) {
                    return Some(sig);
                }
            }
        }

        // Then check stdlib methods (Vec, String, HashMap, etc.)
        let base = receiver_type.split('<').next().unwrap_or(receiver_type);
        let short = base.rsplit("::").next().unwrap_or(base);
        for key in [receiver_type, base, short] {
            if let Some(methods) = self.stdlib_method_signatures.get(key) {
                if let Some(sig) = methods.get(method_name) {
                    return Some(sig);
                }
            }
        }

        None
    }

    /// Method signature for call-site lowering: local registry, then cross-module global.
    pub(crate) fn resolve_method_function_signature(
        &self,
        receiver_type: &str,
        method: &str,
        arg_count: usize,
    ) -> Option<crate::analyzer::FunctionSignature> {
        // A module-path receiver (`let r = store::Repo { .. }`) is its leaf type: methods register as `Repo::m`.
        let leaf = receiver_type.rsplit_once("::").map(|(_, l)| l);
        self.method_sig_exact(receiver_type, method, arg_count)
            .or_else(|| self.method_sig_exact(leaf?, method, arg_count))
    }

    fn method_sig_exact(
        &self,
        receiver_type: &str,
        method: &str,
        arg_count: usize,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let qualified = format!("{receiver_type}::{method}");
        let finalize =
            crate::codegen::rust::call_signature_resolution::finalize_call_site_signature;

        // leaf-name collision keys (`AudioChannel::new`) are last-writer-wins across
        // sibling modules. Prefer caller-module affinity before trusting the bare exact key.
        if let Some(affinity_sig) =
            self.lookup_method_signature_on_receiver_type(receiver_type, method, arg_count)
        {
            let mut resolved = finalize(affinity_sig);
            if let Some(recv_ty) =
                crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                    Some(receiver_type),
                    None,
                )
            {
                crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                    &mut resolved,
                    &recv_ty,
                );
            }
            // Refresh shared-ref metadata from the affinity key's module-qualified global
            // entry when present — never from the poisoned bare leaf key alone.
            if let Some(global) = self.global_signature_registry.as_ref() {
                if let Some(resolved_mod) = crate::codegen::rust::call_signature_resolution::resolve_method_for_call_site_in_module(
                    &self.signature_registry,
                    Some(global),
                    receiver_type,
                    method,
                    arg_count,
                    self.current_caller_module_path().as_deref(),
                ) {
                    if resolved_mod.sig.emitted_rust_ref_params
                        .as_ref()
                        .is_some_and(|flags| flags.iter().any(|&f| f))
                    {
                        crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                            &mut resolved,
                            &resolved_mod.sig,
                        );
                    }
                }
            }
            // Stdlib map/set key methods borrow (`HashMap::get(&K)`). A project
            // skeleton from `std/collections.wj` (`key: K` owned) must not replace that contract — P3.647 would then clone the key into `&Q`.
            if crate::type_classification::is_map_type_name(receiver_type)
                || crate::type_classification::is_set_type_name(receiver_type)
            {
                if let Some(std_sig) =
                    crate::analyzer::SignatureRegistry::stdlib().get_signature(&qualified)
                {
                    let user_idx = usize::from(std_sig.has_self_receiver);
                    let std_borrowed = std_sig
                        .param_ownership
                        .get(user_idx)
                        .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::Borrowed));
                    let resolved_owned = resolved
                        .param_ownership
                        .get(resolved.arg_param_index(0))
                        .is_some_and(|o| matches!(o, crate::analyzer::OwnershipMode::Owned));
                    if std_borrowed && resolved_owned {
                        return Some(finalize(std_sig.clone()));
                    }
                }
            }
            return Some(resolved);
        }

        let local = self.signature_registry.get_signature(&qualified);
        let global_only = self
            .global_signature_registry
            .as_ref()
            .and_then(|g| g.get_signature(&qualified));

        let pick = |local: Option<&crate::analyzer::FunctionSignature>,
                    global: Option<&crate::analyzer::FunctionSignature>|
         -> Option<crate::analyzer::FunctionSignature> {
            match (local, global) {
                (Some(l), Some(g)) if g.emitted_rust_ref_params.is_some()
                    && l.emitted_rust_ref_params.is_none() =>
                {
                    Some(finalize(g.clone()))
                }
                (Some(l), Some(g)) if l.emitted_rust_ref_params.is_some()
                    && g.emitted_rust_ref_params.is_none() =>
                {
                    Some(finalize(l.clone()))
                }
                (Some(l), Some(g))
                    if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                        g, l,
                    ) =>
                {
                    Some(finalize(g.clone()))
                }
                (Some(l), Some(g))
                    if crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                        l, g,
                    ) =>
                {
                    Some(finalize(l.clone()))
                }
                (Some(l), Some(g))
                    if crate::codegen::rust::signature_promotion::converged_has_reference_params_over_bare(
                        l, g,
                    ) =>
                {
                    Some(finalize(g.clone()))
                }
                (Some(l), Some(g))
                    if crate::codegen::rust::signature_promotion::prefer_converged_over_stub(l, g) =>
                {
                    Some(finalize(g.clone()))
                }
                (Some(l), Some(g))
                    if crate::codegen::rust::signature_promotion::prefer_converged_over_stub(g, l) =>
                {
                    Some(finalize(l.clone()))
                }
                // Caller-file stubs can carry `emitted_rust_ref_params = [false, …]` while
                // the defining module's global refresh recorded `[false, true]` for unused
                // string formals (`Squad::new` leader_id → `&str`). Merge global refresh
                // instead of blindly preferring the importer's all-false stub.
                (Some(l), Some(g))
                    if l.emitted_rust_ref_params.is_some()
                        && g.emitted_rust_ref_params.is_some() =>
                {
                    let mut merged = l.clone();
                    crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                        &mut merged, g,
                    );
                    Some(finalize(merged))
                }
                (Some(l), _) => Some(finalize(l.clone())),
                (None, Some(g)) => Some(finalize(g.clone())),
                (None, None) => None,
            }
        };

        let mut resolved = if let Some(sig) = pick(local, global_only) {
            Some(sig)
        } else if let Some(sig) =
            self.find_method_on_receiver_with_global(receiver_type, method, arg_count)
        {
            Some(finalize(sig.clone()))
        } else {
            self.lookup_method_signature(receiver_type, method)
                .map(|ms| finalize(ms.to_function_signature()))
        }?;

        if let Some(recv_ty) =
            crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                Some(receiver_type),
                None,
            )
        {
            crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                &mut resolved,
                &recv_ty,
            );
        }
        // Importer stubs often lack `emitted_rust_ref_params` while the defining module
        // published `[true]` for `&Vec` / `&str` formals (regression-049 `from_bytes`).
        if let Some(g) = global_only {
            if g.emitted_rust_ref_params
                .as_ref()
                .is_some_and(|flags| flags.iter().any(|&f| f))
            {
                crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                    &mut resolved,
                    g,
                );
            } else {
                for pidx in 0..g.param_ownership.len() {
                    if let Some(upgraded) =
                        crate::codegen::rust::signature_promotion::prefer_shared_ref_signature(
                            Some(resolved.clone()),
                            Some(g),
                            pidx,
                        )
                    {
                        resolved = upgraded;
                    }
                }
            }
        }
        if let Some(refreshed) =
            crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
                global_only.cloned(),
                Some(resolved.clone()),
                local.cloned(),
            ])
        {
            resolved = refreshed;
        }
        Some(resolved)
    }

    /// Resolve a method `FunctionSignature` and specialize stdlib generics from a
    /// concrete receiver `Type` (e.g. `Vec<String>` → `push(String)`).
    pub(crate) fn resolve_method_function_signature_specialized(
        &self,
        receiver_type_name: &str,
        method: &str,
        arg_count: usize,
        receiver_ty: Option<&Type>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let mut sig =
            self.resolve_method_function_signature(receiver_type_name, method, arg_count)?;
        if let Some(recv_ty) =
            crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                Some(receiver_type_name),
                receiver_ty,
            )
        {
            crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                &mut sig,
                &recv_ty,
            );
        }
        Some(sig)
    }

    /// Register a user-defined method signature
    /// Called during function generation to build the method registry
    pub fn register_method_signature(&mut self, sig: MethodSignature) {
        self.method_signatures_by_type
            .entry(sig.receiver_type.clone())
            .or_default()
            .insert(sig.method_name.clone(), sig);
    }

    /// Resolve the type of a receiver expression for method calls
    /// Example: `self.inventory.has_item(...)` → resolve type of `self.inventory`
    /// This enables looking up the correct method signature
    #[allow(dead_code)] // Reserved for future type resolution
    pub(crate) fn resolve_receiver_type(&self, receiver: &Expression) -> Option<String> {
        match receiver {
            Expression::Identifier { name, .. } => {
                // Check local variables
                if let Some(ty) = self.local_var_types.get(name.as_str()) {
                    return Some(self.type_to_simple_name(ty));
                }

                // Check function parameters
                for param in &self.current_function_params {
                    if param.name == *name {
                        return Some(self.type_to_simple_name(&param.type_));
                    }
                }

                None
            }
            Expression::FieldAccess { object, field, .. } => {
                // Recursively resolve object type, then look up field type
                let object_type = self.resolve_receiver_type(object)?;

                // Look up field type in struct_field_types
                let field_types = self.struct_field_types.get(&object_type)?;
                let field_type = field_types.get(field.as_str())?;

                Some(self.type_to_simple_name(field_type))
            }
            _ => None,
        }
    }

    /// Convert a Type to a simple name for signature lookup
    /// Example: Type::Custom("Vec") → "Vec", Type::Reference(Box(Custom("String"))) → "String"
    #[allow(dead_code)] // Reserved for future type conversion
    fn type_to_simple_name(&self, ty: &Type) -> String {
        match ty {
            Type::Custom(name) => name.clone(),
            Type::Reference(inner) | Type::MutableReference(inner) => {
                self.type_to_simple_name(inner)
            }
            Type::Vec(_) => "Vec".to_string(),
            Type::Option(_) => "Option".to_string(),
            Type::Result(_, _) => "Result".to_string(),
            Type::Parameterized(base, _) => base.clone(),
            _ => "Unknown".to_string(),
        }
    }
}
