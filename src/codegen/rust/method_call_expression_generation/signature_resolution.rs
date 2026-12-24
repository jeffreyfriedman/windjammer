//! Method call signature resolution — delegates to unified resolver.

use crate::analyzer::FunctionSignature;
use crate::parser::{Expression, Type};

use crate::codegen::rust::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    /// `http.get(req.url)`: a call through an imported runtime module follows the runtime function's own
    /// signature (`get(url: &str)`), whatever the WJ stub declares. Returns whether the runtime borrows argument
    /// `arg_index`; when it does, `call_site_sig` becomes the runtime signature.
    pub(super) fn adopt_runtime_module_signature(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        call_site_sig: &mut Option<FunctionSignature>,
        method_signature: Option<&FunctionSignature>,
    ) -> bool {
        let Expression::Identifier { name, .. } = object else { return false };
        if self.local_var_types.contains_key(name.as_str())
            || self.current_function_params.iter().any(|p| p.name == *name)
            || !crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(name)
        {
            return false;
        }
        let qualified = format!("{name}::{method}");
        let borrows = crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
            &self.signature_registry,
            &qualified,
            call_site_sig.as_ref().or(method_signature),
            arg_index,
        );
        if borrows {
            if let Some(runtime) = crate::codegen::rust::runtime_signatures::runtime_signature(&qualified) {
                *call_site_sig = Some(runtime.clone());
            }
        }
        borrows
    }

    /// Type name used for method registry lookup, peeling stdlib Deref guards.
    fn method_receiver_type_name_peeling_guards(ty: &Type) -> Option<String> {
        let peeled = match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        if let Type::Parameterized(name, args) = peeled {
            let leaf = crate::type_classification::type_name_leaf(name);
            if matches!(
                leaf,
                "MutexGuard"
                    | "RwLockReadGuard"
                    | "RwLockWriteGuard"
                    | "MappedMutexGuard"
                    | "MappedRwLockReadGuard"
                    | "MappedRwLockWriteGuard"
            ) && args.len() == 1
            {
                return Self::method_receiver_type_name_peeling_guards(&args[0])
                    .or_else(|| Self::type_to_name(&args[0]));
            }
        }
        Self::type_to_name(ty)
    }

    /// Registry type name for `self.field` from struct field maps (multipass-safe).
    pub(in crate::codegen::rust) fn self_field_access_receiver_type_name(
        &self,
        object: &Expression<'ast>,
    ) -> Option<String> {
        let Expression::FieldAccess {
            object: base,
            field,
            ..
        } = object
        else {
            return None;
        };
        let Expression::Identifier { name, .. } = &**base else {
            return None;
        };
        if name != "self" {
            return None;
        }
        let struct_name = self.current_struct_name.as_ref()?;
        let fields = self.lookup_struct_field_types(struct_name).or_else(|| {
            struct_name
                .split('<')
                .next()
                .and_then(|base| self.lookup_struct_field_types(base))
        })?;
        fields
            .get(field.as_str())
            .and_then(Self::type_to_name)
    }

    /// Resolve the receiver type for method signature lookup (`self.field` → field type, not owner struct).
    pub(in crate::codegen::rust) fn mc_infer_method_receiver_type_name(
        &self,
        object: &Expression<'ast>,
    ) -> Option<String> {
        if let Expression::Identifier { name, .. } = object {
            if (name == "self" || name == "Self") && self.in_impl_block {
                return self.current_struct_name.clone();
            }
            if let Some(t) = self.local_var_types.get(name) {
                // MutexGuard/RwLock*Guard Deref to the inner payload for method
                // resolution (`Ok(mut app) => app.handle` after Mutex::lock).
                if let Some(tn) = Self::method_receiver_type_name_peeling_guards(t) {
                    return Some(tn);
                }
            }
            if let Some(tn) = self.named_module_const_type(name).and_then(Self::method_receiver_type_name_peeling_guards) {
                return Some(tn);
            }
        }
        if let Expression::FieldAccess {
            object: obj, field, ..
        } = object
        {
            if let Expression::Identifier { name, .. } = &**obj {
                if name == "self" {
                    if let Some(sn) = &self.current_struct_name {
                        if let Some(fields) = self.lookup_struct_field_types(sn) {
                            if let Some(ft) = fields.get(field.as_str()) {
                                if let Some(tn) = Self::type_to_name(ft) {
                                    return Some(tn);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(field_type) = self.infer_expression_type(object) {
                if let Some(name) = Self::type_to_name(&field_type) {
                    return Some(name);
                }
            }
        }
        if let Expression::Index { object, .. } = object {
            if let Expression::FieldAccess {
                object: field_obj,
                field,
                ..
            } = &**object
            {
                if let Expression::Identifier { name, .. } = &**field_obj {
                    if name == "self" {
                        if let Some(sn) = &self.current_struct_name {
                            if let Some(fields) = self.lookup_struct_field_types(sn) {
                                if let Some(field_type) = fields.get(field.as_str()) {
                                    if let Some(elem_type) =
                                        Self::extract_iterator_element_type(field_type)
                                    {
                                        if let Some(tn) = Self::type_to_name(&elem_type) {
                                            return Some(tn);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        self.infer_type_name(object)
    }

    pub(in crate::codegen::rust) fn mc_resolve_method_call_signature(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
    ) -> Option<FunctionSignature> {
        use crate::codegen::rust::call_signature_resolution::finalize_call_site_signature;

        let type_name = self
            .mc_infer_method_receiver_type_name(object)
            .or_else(|| self.infer_type_name(object))
            .or_else(|| {
                if let Expression::Identifier { name, .. } = object {
                    if (name == "Self" || name == "self") && self.in_impl_block {
                        return self.current_struct_name.clone();
                    }
                }
                None
            });

        if let Some(ref tn) = type_name {
            use crate::codegen::rust::call_signature_resolution::{
                finalize_call_site_signature, resolve_method_for_call_site_in_module,
                validate_arg_count, ResolutionMethod, ResolvedSignature,
            };

            let inferred_receiver_ty = self.infer_expression_type(object);
            let from_method_registry = self.lookup_method_signature(tn, method).and_then(|ms| {
                let mut sig = ms.to_function_signature();
                let qualified = format!("{tn}::{method}");
                if let Some(reg) = self.get_signature_with_global(&qualified) {
                    if reg.emitted_rust_ref_params.is_some() {
                        crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                            &mut sig, reg,
                        );
                    }
                }
                if let Some(recv_ty) = crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                    Some(tn),
                    inferred_receiver_ty.as_ref(),
                ) {
                    crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                        &mut sig, &recv_ty,
                    );
                }
                if validate_arg_count(&sig, arguments.len()) {
                    Some(ResolvedSignature {
                        sig,
                        qualified_key: qualified,
                        resolution_method: ResolutionMethod::MethodRegistry,
                        has_collision: false,
                    })
                } else {
                    None
                }
            });

            let from_registry = resolve_method_for_call_site_in_module(
                &self.signature_registry,
                self.global_signature_registry(),
                tn,
                method,
                arguments.len(),
                self.current_caller_module_path().as_deref(),
            );

            // Prefer registry resolution, but never let an analysis-only bare leaf
            // (`info` Borrowed + `Reference(str)`, no emit flags) beat a
            // codegen-refreshed `Logger::info` Owned String formal (P3.602 logger
            // string-lit → owned method arg). Unified registry still wins when it
            // already carries emit flags / owned emission.
            let mut chosen = match (from_registry, from_method_registry) {
                (Some(reg), Some(method_reg)) => {
                    let prefer_method = crate::codegen::rust::signature_promotion::codegen_refreshed_beats_analysis_only(
                        &method_reg.sig,
                        &reg.sig,
                    ) || crate::codegen::rust::signature_promotion::emitted_owned_beats_stale_global_borrow(
                        &method_reg.sig,
                        &reg.sig,
                    ) || crate::codegen::rust::signature_promotion::owned_user_refresh_beats_stdlib_shared_ref(
                        &method_reg.sig,
                        &reg.sig,
                    );
                    if prefer_method {
                        method_reg
                    } else {
                        reg
                    }
                }
                (Some(reg), None) => reg,
                (None, Some(method_reg)) => method_reg,
                (None, None) => {
                    return self
                        .lookup_method_signature_on_receiver_type(tn, method, arguments.len())
                        .map(finalize_call_site_signature);
                }
            };
            crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                &self.signature_registry,
                method,
                &mut chosen.sig,
            );
            if let Some(global) = self.global_signature_registry() {
                crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                    global,
                    method,
                    &mut chosen.sig,
                );
            }
            return Some(finalize_call_site_signature(chosen.sig));
        }

        // Runtime std modules (`strings::join`): resolve `module::method` only when the
        // identifier was imported (`use std::strings`). Bare names like `json` / `server`
        // are often locals — never treat them as modules from a hardcoded list.
        if let Expression::Identifier { name, .. } = object {
            if self.is_imported_runtime_std_module(name) {
                let qualified = format!("{name}::{method}");
                if let Some(sig) = self
                    .get_signature_with_global(&qualified)
                    .cloned()
                    .or_else(|| {
                        self.global_signature_registry()
                            .and_then(|g| g.get_fallback_signature(&qualified).cloned())
                    })
                    .or_else(|| {
                        self.signature_registry
                            .get_fallback_signature(&qualified)
                            .cloned()
                    })
                {
                    if crate::codegen::rust::call_signature_resolution::validate_arg_count(
                        &sig,
                        arguments.len(),
                    ) {
                        return Some(finalize_call_site_signature(sig));
                    }
                }
            }
        }

        // Never homonym-guess `Type::method` when the receiver is a field access — e.g.
        // `self.quest_manager.is_quest_active` must not resolve to `DialogueState::is_quest_active`.
        if matches!(object, Expression::FieldAccess { .. }) {
            return None;
        }

        // No receiver type known: suffix-match with arg-count validation.
        // Never do bare `get_signature(method)` — it could pick any type's method.
        // Skip when same-suffix methods disagree on first-arg ownership
        // (e.g. Vec::remove owned usize vs HashMap::remove borrowed &K) — not a name list.
        if self
            .signature_registry
            .suffix_has_conflicting_first_arg_ownership(method, arguments.len())
            || self.global_signature_registry().is_some_and(|g| {
                g.suffix_has_conflicting_first_arg_ownership(method, arguments.len())
            })
        {
            return None;
        }
        let local_sig = self
            .signature_registry
            .find_own_signature_by_name_and_arg_count(method, arguments.len())
            .cloned();
        let global_sig = self
            .global_signature_registry()
            .and_then(|g| g.find_own_signature_by_name_and_arg_count(method, arguments.len()))
            .cloned();
        match (local_sig, global_sig) {
            (Some(l), Some(g)) => {
                use crate::codegen::rust::call_signature_resolution::ResolutionMethod;
                use crate::codegen::rust::call_signature_resolution::ResolvedSignature;
                let lr = ResolvedSignature {
                    qualified_key: l.name.clone(),
                    has_collision: false,
                    resolution_method: ResolutionMethod::ReceiverQualified,
                    sig: l,
                };
                let gr = ResolvedSignature {
                    qualified_key: g.name.clone(),
                    has_collision: false,
                    resolution_method: ResolutionMethod::ReceiverQualified,
                    sig: g,
                };
                crate::codegen::rust::call_signature_resolution::pick_best_resolved_signature(
                    Some(lr),
                    Some(gr),
                )
                .map(|r| finalize_call_site_signature(r.sig))
            }
            (Some(l), None) => Some(finalize_call_site_signature(l)),
            (None, Some(g)) => Some(finalize_call_site_signature(g)),
            (None, None) => None,
        }
    }

    /// Single source of truth for call-site signature selection.
    ///
    /// `mc_resolve_method_call_signature` already runs `pick_best_resolved_signature`
    /// (method registry vs global). Downstream must not re-resolve via global first — that
    /// resurrects stale declaration stubs with bare `Vec` + `Owned` metadata.
    pub(in crate::codegen::rust) fn mc_select_call_site_signature(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        resolved_from_mc: &Option<FunctionSignature>,
    ) -> Option<FunctionSignature> {
        use crate::codegen::rust::call_signature_resolution::{
            finalize_call_site_signature, has_stale_owned_non_copy_params, validate_arg_count,
        };
        use crate::codegen::rust::signature_promotion::{
            converged_has_reference_params_over_bare, pick_codegen_refreshed_signature,
            prefer_converged_over_stub,
        };

        let is_usable = |sig: &FunctionSignature| {
            validate_arg_count(sig, arguments.len()) && !has_stale_owned_non_copy_params(sig)
        };

        let trace = crate::debug_env::enabled("WJ_SIGNATURE_TRACE");

        let receiver_type_name = self
            .mc_infer_method_receiver_type_name(object)
            .or_else(|| self.infer_type_name(object))
            .or_else(|| {
                if let Expression::Identifier { name, .. } = object {
                    if (name == "Self" || name == "self") && self.in_impl_block {
                        return self.current_struct_name.clone();
                    }
                }
                None
            });

        // Re-resolve against the merged global registry (may differ from the first
        // mc_resolve snapshot when per-file stubs gained Borrowed ownership but kept bare
        // param_types during Step 4B-a).
        let mc_resolved = self
            .mc_resolve_method_call_signature(object, method, arguments)
            .filter(|s| is_usable(s));

        let global_upgraded = receiver_type_name.as_ref().and_then(|tn| {
            use crate::codegen::rust::call_signature_resolution::resolve_method_for_call_site_in_module;
            resolve_method_for_call_site_in_module(
                &self.signature_registry,
                self.global_signature_registry(),
                tn,
                method,
                arguments.len(),
                self.current_caller_module_path().as_deref(),
            )
            .map(|r| finalize_call_site_signature(r.sig))
            .filter(|g| is_usable(g))
        });

        let prefer_global_over = |local: &FunctionSignature, better: &FunctionSignature| -> bool {
            use crate::codegen::rust::signature_promotion::{
                codegen_refreshed_beats_analysis_only, emitted_owned_beats_stale_global_borrow,
            };
            // Codegen-refreshed Owned String (`Logger::info`) must not lose to an
            // analysis-only Borrowed + `Reference(str)` leaf (`info`) — that peeled
            // `String::from("a")` back to bare `"a"` (P3.602).
            if codegen_refreshed_beats_analysis_only(local, better)
                || emitted_owned_beats_stale_global_borrow(local, better)
            {
                return false;
            }
            prefer_converged_over_stub(local, better)
                || converged_has_reference_params_over_bare(local, better)
        };

        if let Some(ref better) = global_upgraded {
            if resolved_from_mc
                .as_ref()
                .is_none_or(|local| !is_usable(local) || prefer_global_over(local, better))
            {
                if trace {
                    crate::neprintln!(
                        "[wj-sig] call-site {method} arg#{}: global SELECTED ({:?})",
                        arguments.len(),
                        better.param_types
                    );
                }
                return Some(better.clone());
            }
        }

        if let Some(sig) = resolved_from_mc {
            if is_usable(sig) {
                if let Some(ref better) = global_upgraded {
                    if prefer_global_over(sig, better) {
                        if trace {
                            crate::neprintln!(
                                "[wj-sig] call-site {method} arg#{}: global UPGRADED ({:?})",
                                arguments.len(),
                                better.param_types
                            );
                        }
                        return Some(better.clone());
                    }
                }
                if let Some(ref mc_sig) = mc_resolved {
                    if prefer_global_over(sig, mc_sig) {
                        if trace {
                            crate::neprintln!(
                                "[wj-sig] call-site {method} arg#{}: mc_resolve UPGRADED ({:?})",
                                arguments.len(),
                                mc_sig.param_types
                            );
                        }
                        return Some(finalize_call_site_signature(mc_sig.clone()));
                    }
                }
                if trace {
                    crate::neprintln!(
                        "[wj-sig] call-site {method} arg#{}: mc_resolve (types={:?} own={:?} name={})",
                        arguments.len(),
                        sig.param_types,
                        sig.param_ownership,
                        sig.name
                    );
                }
                return Some(finalize_call_site_signature(sig.clone()));
            }
        }

        if let Some(ref better) = global_upgraded {
            if mc_resolved
                .as_ref()
                .is_none_or(|local| prefer_global_over(local, better))
            {
                if trace {
                    crate::neprintln!(
                        "[wj-sig] call-site {method} arg#{}: global over mc_resolved ({:?})",
                        arguments.len(),
                        better.param_types
                    );
                }
                return Some(better.clone());
            }
        }

        if let Some(ref sig) = mc_resolved {
            if is_usable(sig) {
                return Some(finalize_call_site_signature(sig.clone()));
            }
        }

        receiver_type_name
            .as_ref()
            .and_then(|tn| {
                self.resolve_call_signature_with_global(
                    &format!("{tn}::{method}"),
                    Some(tn.as_str()),
                    arguments.len(),
                )
                .map(|r| finalize_call_site_signature(r.sig))
                .filter(|sig| is_usable(sig))
            })
            .or_else(|| {
                receiver_type_name.as_ref().and_then(|tn| {
                    self.lookup_method_signature_on_receiver_type(tn, method, arguments.len())
                        .map(finalize_call_site_signature)
                        .filter(|sig| is_usable(sig))
                })
            })
            .or_else(|| {
                resolved_from_mc
                    .as_ref()
                    .filter(|sig| is_usable(sig))
                    .cloned()
                    .map(finalize_call_site_signature)
            })
            .or_else(|| {
                receiver_type_name.as_ref().and_then(|tn| {
                    let qualified = format!("{tn}::{method}");
                    pick_codegen_refreshed_signature([
                        self.global_signature_registry()
                            .and_then(|g| g.get_signature(&qualified).cloned()),
                        self.signature_registry.get_signature(&qualified).cloned(),
                        global_upgraded.clone(),
                        mc_resolved.clone(),
                        resolved_from_mc.as_ref().cloned(),
                    ])
                    .filter(|s| validate_arg_count(s, arguments.len()))
                    .map(|sig| {
                        if trace {
                            crate::neprintln!(
                                "[wj-sig] call-site {method} arg#{}: pick_codegen_refreshed ({:?} own={:?})",
                                arguments.len(),
                                sig.param_types,
                                sig.param_ownership,
                            );
                        }
                        finalize_call_site_signature(sig)
                    })
                })
            })
            .or_else(|| {
                // Match bindings (`Ok(mut app)` after Mutex::lock) often have no
                // inferred receiver. Still prefer a codegen-refreshed `Type::method`
                // so demoted `&str` formals borrow at the call site.
                //
                // Fail closed when `*::{method}` disagrees on first-arg ownership
                // (Vec::remove Owned usize vs HashMap::remove Borrowed &K). Scanning
                // `reg.signatures` (HashMap) and picking one was nondeterministic —
                // tip flaked `codepoints.remove(pos)` ↔ `remove(&pos)`.
                if self
                    .signature_registry
                    .suffix_has_conflicting_first_arg_ownership(method, arguments.len())
                    || self.global_signature_registry().is_some_and(|g| {
                        g.suffix_has_conflicting_first_arg_ownership(method, arguments.len())
                    })
                {
                    if trace {
                        crate::neprintln!(
                            "[wj-sig] call-site {method} arg#{}: no-receiver SKIP conflicting homonyms",
                            arguments.len(),
                        );
                    }
                    return None;
                }
                let suffix = format!("::{method}");
                // A receiver of known type (inferred, or built by `Type::f(..)`) calls `Type::method` or a trait's method.
                let receiver_known = receiver_type_name.clone().or_else(|| self.receiver_static_call_type(object));
                let mut candidates: Vec<Option<FunctionSignature>> = Vec::new();
                let push = |reg: &crate::analyzer::SignatureRegistry,
                            out: &mut Vec<Option<FunctionSignature>>| {
                    for (key, sig) in &reg.signatures {
                        if key.ends_with(&suffix)
                            && validate_arg_count(sig, arguments.len())
                            && reg.key_may_name_method_of(key, receiver_known.as_deref(), method)
                        {
                            out.push(Some(sig.clone()));
                        }
                    }
                };
                if let Some(g) = self.global_signature_registry() {
                    push(g, &mut candidates);
                }
                push(&self.signature_registry, &mut candidates);
                candidates.push(mc_resolved.clone());
                candidates.push(resolved_from_mc.as_ref().cloned());
                pick_codegen_refreshed_signature(candidates)
                    .filter(|s| is_usable(s))
                    .map(|sig| {
                        if trace {
                            crate::neprintln!(
                                "[wj-sig] call-site {method} arg#{}: no-receiver pick_codegen_refreshed ({:?})",
                                arguments.len(),
                                sig.param_types,
                            );
                        }
                        finalize_call_site_signature(sig)
                    })
            })
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// A formal the callee declares by value and emits owned (`find(self, id: Id)`, `Id` a non-text struct declared
    /// in another module) takes the argument as is: the `&str`/key normalization is for text and map-key slots only.
    pub(super) fn arg_is_emit_owned_value_formal(
        &self,
        sig: Option<&FunctionSignature>,
        arg_index: usize,
        receiver_type_name: Option<&str>,
    ) -> bool {
        sig.is_some_and(|sig| {
            let pidx = sig.arg_param_index(arg_index);
            !self.is_collection_key_lookup_at_site(sig, arg_index, receiver_type_name)
                && crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx)
                && sig.formal_param_type(pidx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                })
        })
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Method-level map-key is true when the *first* user arg is Borrowed (incl. demoted `&str` on `has_item`).
    /// Never run string-key normalize on later Copy field args (`item.quantity` -> `&i32` E0308). Per-arg
    /// collection-key / Pattern slots still normalize. `site` is (argument, signature, index, receiver type name);
    /// `slots` is (expects_collection_key, expects_pattern).
    pub(super) fn skips_copy_field_key_norm(
        &self,
        site: (&Expression<'ast>, Option<&FunctionSignature>, usize, Option<&str>),
        slots: (bool, bool),
    ) -> bool {
        let (arg_expr, sig, i, receiver_type_name) = site;
        let (expects_collection_key, expects_pattern) = slots;
        expects_collection_key
            && !expects_pattern
            && matches!(arg_expr, Expression::FieldAccess { .. } | Expression::Index { .. })
            && self.expression_is_copy(arg_expr)
            && !sig.is_some_and(|sig| self.is_collection_key_lookup_at_site(sig, i, receiver_type_name))
    }
}
