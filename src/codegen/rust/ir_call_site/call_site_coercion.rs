//! `apply_ir_call_site_coercion`: the IR call-site coercion of one argument against its callee signature.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use super::safety_type_inference::ownership_from_rust_expr;
use crate::ir::coercion::compute_coercion;
use crate::ir::coercion::CoercionKind;
use crate::ir::safety_type::{BaseType, OwnedType, Region};
use crate::ir::signature_bridge::{safety_type_from_parser_type, safety_type_from_signature_param};
use crate::ir::target_encodings::{apply_coercion, Target};
use crate::parser::{Expression, Literal, Statement, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Apply IR-driven coercion to a call-site argument when call_sites cutover is on.
    ///
    /// For known callees this is total: always returns `Some` when `call_sites` is on.
    /// Missing signatures at module boundaries are recorded as hard errors (fail closed).
    pub(crate) fn apply_ir_call_site_coercion(
        &self,
        registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        arg_expr: &Expression<'ast>,
        arg_str: &str,
        local_sig: Option<&crate::analyzer::FunctionSignature>,
        receiver_type_name: Option<&str>,
        user_arg_count: Option<usize>,
    ) -> Option<String> {
        if !self.ir_cutover.call_sites {
            return None;
        }

        // User-written `&x` / `&mut x`: preserve only when callee expects a borrow.
        // Owned formals need IR coercion (clone/deref), not passthrough.
        if crate::codegen::rust::expression_helpers::is_reference_expression(arg_expr)
            || ownership_from_rust_expr(arg_str).is_some()
        {
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            let early_sig = registry
                .get_signature(callee_name)
                .cloned()
                .or_else(|| registry.lookup_method(callee_name).cloned())
                .or_else(|| {
                    local_sig
                        .cloned()
                        .filter(|local| local.emitted_rust_ref_params.is_none())
                })
                .or_else(|| local_sig.cloned())
                .or_else(|| {
                    receiver_type_name.and_then(|rt| {
                        self.resolve_method_function_signature(
                            rt,
                            simple,
                            user_arg_count.unwrap_or(arg_index + 1),
                        )
                    })
                });
            if let Some(ref sig) = early_sig {
                let pidx = sig.arg_param_index(arg_index);
                let wants_borrow = sig.param_types.get(pidx).is_some_and(|t| {
                    matches!(t, Type::Reference(_) | Type::MutableReference(_))
                }) || matches!(
                    crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                        sig, arg_index,
                    ),
                    crate::analyzer::OwnershipMode::Borrowed | crate::analyzer::OwnershipMode::MutBorrowed,
                ) || sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(pidx))
                    .copied()
                    == Some(true);
                if wants_borrow {
                    let early = crate::ir::target_encodings::rust_shared_borrow(arg_str);
                    return Some(early);
                }
            }
        }

        // Never skip auto-clone when the callee emits owned formals: analyzer/global
        // stubs may still say Borrowed (`&Vec`) while codegen emits `Vec` (regression-056/059).
        let emits_owned_formal = self.ir_callee_arg_emits_owned_contract(
            registry,
            callee_name,
            arg_index,
            user_arg_count,
            local_sig,
        );
        let skip_auto_clone_for_borrow = !emits_owned_formal
            && (self.ir_callee_arg_expects_shared_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                local_sig,
            ) || self.ir_callee_arg_expects_mut_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                local_sig,
            ));
        let skip_auto_clone_for_field_extract = matches!(arg_expr, Expression::Identifier { .. }
            if self.callee_param_field_extracts_by_name(callee_name, arg_index));
        let collecting_ref_vec = matches!(arg_expr, Expression::Identifier { name, .. }
        if (self.borrowed_iterator_vars.contains(name)
            || self.local_var_types.get(name).is_some_and(|t| {
                matches!(t, Type::Reference(_) | Type::MutableReference(_))
            }))
        && crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
            self.current_function_return_type.as_ref(),
        ));
        // Analysis-driven reuse clones must win over stale demoted/`&T` formals
        // (same policy for bare params and field/index paths).
        let auto_clone_wants = match arg_expr {
            Expression::Identifier { name, .. } => match (callee_name, arg_index) {
                (callee, idx)
                    if !emits_owned_formal
                        && self.callee_arg_expects_borrow_at_call(callee, idx) =>
                {
                    false
                }
                _ => self
                    .auto_clone_analysis
                    .as_ref()
                    .is_some_and(|a| a.needs_clone(name, self.current_statement_idx).is_some()),
            },
            Expression::FieldAccess { .. } | Expression::Index { .. } => {
                match (callee_name, arg_index) {
                    (callee, idx)
                        if !emits_owned_formal
                            && self.callee_arg_expects_borrow_at_call(callee, idx) =>
                    {
                        false
                    }
                    _ => self.auto_clone_field_path_wants_at_call(
                        arg_expr,
                        Some(callee_name),
                        Some(arg_index),
                        emits_owned_formal,
                    ),
                }
            }
            _ => false,
        };
        let mut prepared_arg = match arg_expr {
            Expression::Unary {
                op: crate::parser::UnaryOp::Deref,
                operand,
                ..
            } if self.expression_is_copy(operand)
                || self.infer_expression_type(operand).is_some_and(|t| {
                    matches!(
                        t,
                        Type::Reference(inner) | Type::MutableReference(inner)
                            if self.is_type_copy(inner.as_ref())
                    )
                }) =>
            {
                crate::codegen::rust::call_site_borrow::normalize_explicit_deref_copy_operand(
                    arg_expr, arg_str,
                )
            }
            Expression::Identifier { .. }
                // Mut formals: never auto-clone (reuse analysis must not override).
                // Shared demoted formals may still take analysis-driven clones.
                if (!skip_auto_clone_for_borrow
                    || (auto_clone_wants
                        && !self.ir_callee_arg_expects_mut_borrow(
                            registry,
                            callee_name,
                            arg_index,
                            user_arg_count,
                            local_sig,
                        )))
                    && !skip_auto_clone_for_field_extract
                    && !collecting_ref_vec =>
            {
                self.maybe_auto_clone_call_arg(
                    arg_expr,
                    arg_str,
                    Some(callee_name),
                    Some(arg_index),
                )
            }
            // Field paths (`record.key`) moved into owned formals + reused in loops
            // need `.clone()`; identifier-only auto-clone misses them (regression-059).
            Expression::FieldAccess { .. } | Expression::Index { .. }
                if (!skip_auto_clone_for_borrow
                    || (auto_clone_wants
                        && !self.ir_callee_arg_expects_mut_borrow(
                            registry,
                            callee_name,
                            arg_index,
                            user_arg_count,
                            local_sig,
                        )))
                    && !skip_auto_clone_for_field_extract =>
            {
                self.maybe_auto_clone_call_arg(
                    arg_expr,
                    arg_str,
                    Some(callee_name),
                    Some(arg_index),
                )
            }
            _ => arg_str.to_string(),
        };

        let method_simple = callee_name.rsplit("::").next().unwrap_or(callee_name);

        // Module-qualified free calls without an exact registry key: fail closed.
        // Do not coerce from cross-module homonyms or guess ownership. Inline `mod`
        // callees may register only the bare name — allow that fallback.
        // Method calls supply a receiver type — never treat them as module boundaries
        // even if a buggy callee key looks like `local_var::method`.
        if receiver_type_name.is_none()
            && Self::is_module_boundary_callee(callee_name)
            && self.same_crate_callee_key(callee_name).is_none()
            && !self.path_call_through_same_crate_use(callee_name)
            && !crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(
                crate::codegen::rust::stdlib_method_traits::runtime_module_segment_from_callee_path(
                    callee_name,
                ),
            )
        {
            let has_exact_module_sig = registry.get_signature(callee_name).is_some()
                || self
                    .global_signature_registry
                    .as_ref()
                    .is_some_and(|g| g.get_signature(callee_name).is_some());
            let has_inline_simple_sig = self.inline_module_qualified_call(callee_name)
                && (registry.get_signature(method_simple).is_some()
                    || self
                        .global_signature_registry
                        .as_ref()
                        .is_some_and(|g| g.get_signature(method_simple).is_some())
                    || local_sig.is_some());
            // Exact `mod::fn` or inline `mod` bare-name registration only.
            // Bare dependency homonyms (`circuit_delta_from_edge_inserts` without
            // `dep_crate::` alias) and unknown crates must fail closed — never guess
            // ownership or continue into IR promotion (scene_builder `set_if` needs a
            // registered `station_builder::set_if` / crate-prefix key).
            if !has_exact_module_sig && !has_inline_simple_sig {
                self.report_missing_boundary_signature(callee_name);
                return Some(prepared_arg);
            }
        }

        let lookup_callee = self.signature_lookup_callee_name(callee_name);
        let lookup = lookup_callee.as_ref();
        let import_alias_resolved = self.import_fn_alias_map.contains_key(callee_name);
        let simple = lookup.rsplit("::").next().unwrap_or(lookup);
        // Lexical scope: a bare call of a function this file declares names that function; a global entry under
        // the same bare key that declares another function belongs to another module.
        let own = if receiver_type_name.is_none() { self.own_file_definition(callee_name) } else { None };
        let same_function = |s: &crate::analyzer::FunctionSignature| own.as_ref().is_none_or(|o| o.declares_same_function(s));
        let mut sig = if receiver_type_name.is_none() && !callee_name.contains("::") {
            self.bare_free_callee_ir_signature(registry, lookup, simple, import_alias_resolved, local_sig, &same_function)
        } else if crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
            callee_name,
        ) {
            // bare leaf keys (`AudioChannel::new`) are last-writer-wins across
            // sibling modules. Prefer caller-module affinity (and the already-resolved
            // `local_sig` from plain-call lookup) over `get_signature("Type::method")`.
            let arg_count = user_arg_count.unwrap_or(arg_index + 1);
            let affinity = callee_name.rsplit_once("::").and_then(|(receiver_ty, method)| {
                self.lookup_method_signature_on_receiver_type(receiver_ty, method, arg_count)
            });
            affinity.or_else(|| local_sig.cloned()).or_else(|| {
                let from_local = local_sig.cloned();
                let from_reg = registry.get_signature(callee_name).cloned();
                let from_global = self
                    .global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(callee_name).cloned());
                crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
                    from_local,
                    from_reg,
                    from_global,
                ])
            })
        } else {
            let from_local = local_sig.cloned();
            let from_reg = registry
                .get_signature(lookup)
                .cloned()
                .or_else(|| registry.get_signature(callee_name).cloned());
            let from_global = self
                .global_signature_registry
                .as_ref()
                .and_then(|g| {
                    g.get_signature(lookup)
                        .cloned()
                        .or_else(|| g.get_signature(callee_name).cloned())
                });
            let from_simple = if self.inline_module_qualified_call(callee_name)
                || callee_name.starts_with("crate::")
            {
                registry.get_signature(lookup).cloned().or_else(|| {
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(lookup).cloned())
                })
            } else {
                None
            };
            // Exact stdlib key (`strings::contains`) — do not gate on the
            // runtime-module set; WJ stubs must not own-coerce `&str` needles.
            let stdlib = SignatureRegistry::stdlib();
            let from_stdlib_top = stdlib.get_signature(callee_name).cloned();
            let from_stdlib_fb = stdlib.get_fallback_signature(callee_name).cloned();
            crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
                from_stdlib_top,
                from_stdlib_fb,
                from_global,
                from_reg,
                from_simple,
                from_local,
            ])
        }
        .or_else(|| registry.lookup_method(callee_name).cloned());
        let _sig_for_owned_literal = sig.clone();
        // Upgrade stale owned WJ `string` formals to defining-module `&str` emission.
        // Never consult bare method-name keys for type-qualified calls (`App::record_resource`)
        // — homonyms can replace the whole signature with unrelated Borrowed formals.
        if let Some(ref base) = sig {
            let pidx = base.arg_param_index(arg_index);
            let mut upgraded = sig.clone();
            let skip_bare_homonym =
                crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                    callee_name,
                );
            let stdlib = SignatureRegistry::stdlib();
            let challengers: Vec<Option<&crate::analyzer::FunctionSignature>> =
                if skip_bare_homonym || import_alias_resolved {
                    vec![
                        stdlib.get_signature(lookup),
                        stdlib.get_signature(callee_name),
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(lookup)),
                        registry.get_signature(lookup),
                    ]
                } else {
                    vec![
                        stdlib.get_signature(lookup),
                        stdlib.get_signature(callee_name),
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(callee_name)),
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(simple)),
                        registry.get_signature(callee_name),
                        registry.get_signature(simple),
                    ]
                };
            for challenger in challengers {
                let challenger = challenger.filter(|s| same_function(s));
                upgraded =
                    crate::codegen::rust::signature_promotion::prefer_shared_text_ref_signature(
                        upgraded, challenger, pidx,
                    );
            }
            sig = upgraded;
        }

        // `app.handle(...)` is a bare method name; Type::method refresh above does not
        // run. After `App::handle` emit, prefer its mixed `&str`+`String` flags so
        // later empty lits own (notes-api handle_request).
        if let Some(rt) = receiver_type_name {
            let arg_count = user_arg_count.unwrap_or(arg_index + 1);
            if let Some(method_sig) =
                self.resolve_method_function_signature(rt, method_simple, arg_count)
            {
                let take_refresh = method_sig.emitted_rust_ref_params.is_some()
                    && sig.as_ref().is_none_or(|local| {
                        local.emitted_rust_ref_params.is_none()
                            || crate::codegen::rust::signature_promotion::defining_mixed_owned_emission_beats(
                                &method_sig,
                                local,
                            )
                    });
                if take_refresh {
                    sig = Some(method_sig);
                }
            }
        }

        if let Some((receiver_ty, method)) = callee_name.rsplit_once("::") {
            // Only Type::method (uppercase receiver). Runtime modules (`strings::join`)
            // and lowercase module paths must keep the free-function / prefer-shared sig —
            // resolving `strings` as a type picks Vec::join-style owned contracts and
            // forces `parts.clone()` into `&[String]` formals (flat lib.wj / wj test).
            if crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                callee_name,
            ) {
                let arg_count = user_arg_count.unwrap_or(arg_index + 1);
                let inferred_recv = receiver_type_name.and_then(|rt| {
                    crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                        Some(rt),
                        None,
                    )
                });
                if let Some(method_sig) = self.resolve_method_function_signature_specialized(
                    receiver_ty,
                    method,
                    arg_count,
                    inferred_recv.as_ref(),
                ) {
                    let prefer_method = sig.as_ref().is_none_or(|local| {
                        let local_idx = local.arg_param_index(arg_index);
                        let _method_idx = method_sig.arg_param_index(arg_index);
                        // Keep local owned / Copy-aggregate contracts over stale method Ref wraps
                        // (regression-060 `other: Lsn` must not become `&through` via method_ref prefer).
                        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            local, local_idx,
                        ) {
                            return false;
                        }
                        if local.formal_param_type(local_idx).is_some_and(|t| {
                            let bare = match t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    inner.as_ref()
                                }
                                other => other,
                            };
                            self.is_type_copy(bare)
                                && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                        }) {
                            return false;
                        }
                        let local_ref = local
                            .param_types
                            .get(local_idx)
                            .is_some_and(|t| matches!(t, Type::Reference(_)));
                        let method_idx = method_sig.arg_param_index(arg_index);
                        let copy_aggregate_method = method_sig
                            .formal_param_type(method_idx)
                            .is_some_and(|t| {
                                let bare = match t {
                                    Type::Reference(inner) | Type::MutableReference(inner) => {
                                        inner.as_ref()
                                    }
                                    other => other,
                                };
                                self.is_type_copy(bare)
                                    && !crate::type_classification::is_copy_pass_by_value_formal(
                                        bare,
                                    )
                            });
                        let method_emits_shared = crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            &method_sig, method_idx,
                        );
                        let local_owned = matches!(
                            crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                                local, local_idx,
                            ),
                            crate::analyzer::OwnershipMode::Owned
                        );
                        (method_emits_shared && !local_ref && !copy_aggregate_method)
                            || (local_owned && method_emits_shared && !copy_aggregate_method)
                    }) || crate::codegen::rust::signature_promotion::method_registry_reflects_emitted_owned(
                        &method_sig,
                    ) || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &method_sig,
                        method_sig.arg_param_index(arg_index),
                    );
                    if prefer_method {
                        sig = Some(method_sig);
                    }
                }
            }
        }

        if let Some(global) = self.global_signature_registry.as_ref() {
            if let Some(global_sig) = global.get_signature(callee_name).filter(|s| same_function(s)) {
                let global_idx = global_sig.arg_param_index(arg_index);
                let method_registry_owned = crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                    callee_name,
                ) && callee_name.rsplit_once("::").is_some_and(
                    |(receiver_ty, method)| {
                        let arg_count = user_arg_count.unwrap_or(arg_index + 1);
                        self.resolve_method_function_signature(receiver_ty, method, arg_count)
                            .map(|method_sig| {
                                crate::codegen::rust::signature_promotion::method_registry_reflects_emitted_owned(
                                    &method_sig,
                                ) || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                    &method_sig,
                                    method_sig.arg_param_index(arg_index),
                                )
                            })
                            .unwrap_or(false)
                    },
                );
                let prefer_global = !method_registry_owned
                    && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        global_sig, global_idx,
                    )
                    && sig.as_ref().is_none_or(|local_sig| {
                        let idx = local_sig.arg_param_index(arg_index);
                        if local_sig
                            .formal_param_type(idx)
                            .or_else(|| local_sig.param_types.get(idx))
                            .is_some_and(
                                crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait,
                            )
                        {
                            return false;
                        }
                        // Never replace codegen-owned / Copy-aggregate formals with a stale
                        // global Borrowed wrap (regression-060 `is_at_or_before(&through)` vs `other: Lsn`).
                        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            local_sig, idx,
                        ) {
                            return false;
                        }
                        // P3.254: bare user owned WJ `string` must not yield to a stdlib/
                        // global `get` (etc.) Borrowed homonym — keep the defining-module
                        // owned contract so call sites move, not `&text`.
                        if !callee_name.contains("::")
                            && !local_sig.name.contains("::")
                            && !crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(
                                &local_sig.name,
                            )
                            && (crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                                local_sig, idx,
                            ) || local_sig.param_types.get(idx).is_some_and(|t| {
                                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                                    && crate::codegen::rust::types::is_windjammer_text_type(t)
                            }))
                            && (matches!(
                                local_sig.param_ownership.get(idx),
                                Some(crate::analyzer::OwnershipMode::Owned)
                            ) || local_sig
                                .emitted_rust_ref_params
                                .as_ref()
                                .and_then(|f| f.get(idx))
                                .copied()
                                == Some(false))
                        {
                            return false;
                        }
                        if local_sig.formal_param_type(idx).is_some_and(|t| {
                            let bare = match t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    inner.as_ref()
                                }
                                other => other,
                            };
                            self.is_type_copy(bare)
                                && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                        }) {
                            return false;
                        }
                        let local_eff =
                        crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                            local_sig, idx,
                        );
                        let global_idx = global_sig.arg_param_index(arg_index);
                        let global_eff =
                        crate::codegen::rust::call_signature_resolution::effective_param_ownership(
                            global_sig, global_idx,
                        );
                        let global_ref_ty = global_sig
                            .param_types
                            .get(global_idx)
                            .is_some_and(|t| matches!(t, Type::Reference(_)));
                        let local_owned =
                            matches!(local_eff, crate::analyzer::OwnershipMode::Owned);
                        let global_borrows = matches!(
                            global_eff,
                            crate::analyzer::OwnershipMode::Borrowed
                                | crate::analyzer::OwnershipMode::MutBorrowed
                        ) || global_ref_ty
                            || matches!(
                                global_sig.param_ownership.get(global_idx),
                                Some(crate::analyzer::OwnershipMode::Borrowed)
                                    | Some(crate::analyzer::OwnershipMode::MutBorrowed)
                            );
                        local_owned && global_borrows
                    });
                if prefer_global && !sig.as_ref().is_some_and(|local_sig| {
                    crate::codegen::rust::signature_promotion::user_owned_slot_beats_stdlib_homonym(
                        local_sig, global_sig, arg_index,
                    )
                }) {
                    sig = Some(global_sig.clone());
                }
            }
        }

        // Last-write stdlib/runtime boundary:
        // - shared text (`strings::contains` needle `&str`) beats WJ owned stubs
        // - owned generic (`json::to_string(value: T)`) beats MutBorrowed `to_string` homonyms
        {
            let stdlib = SignatureRegistry::stdlib();
            let std_sig = stdlib
                .get_signature(callee_name)
                .or_else(|| stdlib.get_signature(lookup))
                .filter(|s| same_function(s));
            if let Some(std_sig) = std_sig {
                let std_idx = std_sig.arg_param_index(arg_index);
                if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    std_sig, std_idx,
                ) {
                    sig = Some(std_sig.clone());
                } else {
                    let pidx = sig
                        .as_ref()
                        .map(|s| s.arg_param_index(arg_index))
                        .unwrap_or(arg_index);
                    sig =
                        crate::codegen::rust::signature_promotion::prefer_shared_text_ref_signature(
                            sig,
                            Some(std_sig),
                            pidx,
                        );
                }
            }
        }

        if callee_name.starts_with("Self::") {
            if let Some(ref tn) = self.current_struct_name {
                if let Some(method) = callee_name.strip_prefix("Self::") {
                    if let Some(ms) = self.lookup_method_signature(tn, method) {
                        sig = Some(ms.to_function_signature());
                    }
                }
            }
        }

        let Some(mut sig) = sig else {
            // Unresolved non-boundary callees (stdlib Pattern, bare names): finish
            // via runtime/registry helpers — never name-based ownership guesses.
            let mut finished = self.finish_runtime_std_call_arg(
                callee_name,
                arg_index,
                arg_expr,
                prepared_arg,
                None,
                receiver_type_name,
            );
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.into_string_formal_params.contains(name) {
                    while finished.starts_with("&mut ") {
                        finished = finished["&mut ".len()..].trim().to_string();
                    }
                    while finished.starts_with('&') {
                        finished = finished[1..].trim().to_string();
                    }
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut finished);
                    if !finished.ends_with(".into()")
                        && !finished.ends_with(".to_string()")
                        && !finished.ends_with(".to_owned()")
                    {
                        finished = format!("{finished}.into()");
                    }
                    return Some(finished);
                }
            }
            self.apply_registry_borrow_to_call_arg(
                &mut finished,
                arg_expr,
                receiver_type_name,
                method_simple,
                arg_index,
                user_arg_count,
            );
            // Unresolved stdlib Pattern/`&str` methods still need `&needle` when the
            // registry knows the formal is `&str` (e.g. `String::find` in stdlib_meta).
            if !finished.starts_with('&')
                && crate::codegen::rust::stdlib_method_traits::method_arg_expects_rust_str_ref_qualified(
                    method_simple,
                    receiver_type_name.or(Some("String")),
                    registry,
                    arg_index,
                )
                && !crate::codegen::rust::call_site_borrow::expression_is_copy_literal(arg_expr)
            {
                crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                    arg_expr,
                    &mut finished,
                );
                if !finished.starts_with('&')
                    && !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                {
                    finished = crate::ir::target_encodings::rust_shared_borrow(&finished);
                }
            }
            // Unresolved callee still needs multi-use clones (regression-063 seed_write).
            // Copy aggregates (BatchHandle match payloads) are Identity — never clone.
            if !self.call_arg_is_copy_identity(arg_expr, None) {
                finished = self.maybe_auto_clone_call_arg(
                    arg_expr,
                    &finished,
                    Some(callee_name),
                    Some(arg_index),
                );
            } else {
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut finished);
            }
            if matches!(
                arg_expr,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            ) && crate::codegen::rust::string_utilities::type_qualified_associated_string_literal_needs_rust_owned_string(
                callee_name,
                arg_index,
                None,
                registry,
                self.global_signature_registry.as_deref(),
            ) && !crate::codegen::rust::string_utilities::already_owned_string_expr(&finished)
            {
                finished = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                    finished.trim_start_matches('&'),
                );
            }
            return Some(
                crate::codegen::rust::expression_utilities::sanitize_cast_trailing_clone(&finished),
            );
        };

        // Specialize stdlib generics (`Vec::push(T)` → `push(String)` on `Vec<String>`).
        if let Some(recv_ty) =
            crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                receiver_type_name,
                None,
            )
        {
            crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                &mut sig, &recv_ty,
            );
        }

        // Unified local+global resolution (same as `mc_resolve_method_call_signature`) so
        // stale per-caller registry stubs do not beat converged defining-module metadata.
        if let Some(rt) = receiver_type_name {
            if let Some(resolved) =
                crate::codegen::rust::call_signature_resolution::resolve_method_for_call_site_in_module(
                    registry,
                    self.global_signature_registry.as_deref(),
                    rt,
                    method_simple,
                    user_arg_count.unwrap_or(arg_index + 1),
                    self.current_caller_module_path().as_deref(),
                )
            {
                sig = resolved.sig;
            }
            // Fallback: per-caller registry snapshots can predate defining-module
            // convergence; trust the merged global entry when it expects shared borrow.
            // Never downgrade codegen-owned Copy-aggregate locals (regression-060
            // `is_at_or_before(&through)` vs emitted `other: Lsn`). Non-Copy owned
            // formals (Key::has_key) may still need global convergence for clone paths.
            if let Some(global) = self.global_signature_registry.as_deref() {
                let qualified = format!("{rt}::{method_simple}");
                if let Some(gs) = global.get_signature(&qualified) {
                    let gidx = gs.arg_param_index(arg_index);
                    if crate::ir::signature_bridge::call_site_expects_shared_borrow(gs, gidx) {
                        let pidx = sig.arg_param_index(arg_index);
                        let local_copy_aggregate_owned = sig
                            .formal_param_type(pidx)
                            .is_some_and(|t| {
                                let bare = match t {
                                    Type::Reference(inner) | Type::MutableReference(inner) => {
                                        inner.as_ref()
                                    }
                                    other => other,
                                };
                                self.is_type_copy(bare)
                                    && !crate::type_classification::is_copy_pass_by_value_formal(
                                        bare,
                                    )
                            })
                            && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                &sig, pidx,
                            )
                                || sig
                                    .emitted_rust_ref_params
                                    .as_ref()
                                    .and_then(|flags| flags.get(pidx))
                                    .copied()
                                    != Some(true));
                        let local_bare_owned_user =
                            crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                                &sig, pidx,
                            );
                        if !crate::ir::signature_bridge::call_site_expects_shared_borrow(&sig, pidx)
                            && !local_copy_aggregate_owned
                            && !local_bare_owned_user
                        {
                            sig = gs.clone();
                        }
                    }
                }
            }
        }

        // Method callees: always attempt defining-module codegen refresh merge so
        // `emitted_rust_ref_params` / owned Copy-aggregate formals beat stale analyzer
        // `Reference(Lsn)` stubs (`&through` into `other: Lsn`, regression-060). No-op when the
        // registry lacks refresh metadata.
        if let Some(rt) = receiver_type_name {
            let qualified = format!("{rt}::{method_simple}");
            let refresh_keys = vec![qualified, callee_name.to_string()];
            crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                &mut sig,
                registry,
                &refresh_keys,
            );
            if let Some(global) = self.global_signature_registry.as_ref() {
                crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                    &mut sig,
                    global,
                    &refresh_keys,
                );
            }
        }

        // Inline `mod gpu { … }` callees: don't coerce string literals to owned String
        // when module origin can't be verified (single-file conservative guard).
        if self.inline_module_qualified_call(callee_name)
            && matches!(
                arg_expr,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            )
        {
            return Some(prepared_arg);
        }

        let receiver_is_set = receiver_type_name
            .is_some_and(crate::codegen::rust::stdlib_method_traits::is_set_type_name);

        // Refresh free-fn signatures from the codegen registry before expected-type /
        // coercion decisions — analyzer stubs often still say bare `string`+Owned while
        // the defining-fn refresh recorded `&str` (`process("hello")` must stay bare).
        // Mirror method path: merge defining-module `emitted_rust_ref_params` so owned
        // Custom formals (`csr: DenseCsr`) beat cold-meta Borrowed stubs.
        // Skip type-qualified associated calls (`ServerResponse::error`) — bare `error`
        // would merge `log::error`'s `&str` formal onto owned i64 status.
        if receiver_type_name.is_none()
            && !crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
                callee_name,
            )
        {
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            let lookup_callee = self.signature_lookup_callee_name(callee_name);
            let lookup_ref = lookup_callee.as_ref();
            let import_alias = self.is_import_alias_cross_crate_call(callee_name);
            let skip_bare_spawn_homonym =
                crate::codegen::rust::call_signature_resolution::qualified_callee_skips_bare_homonym_lookup(
                    callee_name,
                ) || import_alias;
            let refresh_keys =
                crate::codegen::rust::call_signature_resolution::codegen_refresh_lookup_keys(
                    callee_name,
                    lookup_ref,
                    import_alias,
                    skip_bare_spawn_homonym,
                );
            crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                &mut sig,
                registry,
                &refresh_keys,
            );
            if let Some(global) = self.global_signature_registry.as_ref() {
                crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                    &mut sig,
                    global,
                    &refresh_keys,
                );
                for key in refresh_keys.iter().map(String::as_str) {
                    if let Some(reg) = global.lookup_method(key) {
                        if reg.emitted_rust_ref_params.is_some() {
                            crate::codegen::rust::signature_promotion::merge_codegen_refresh_metadata(
                                &mut sig,
                                reg,
                            );
                            break;
                        }
                    }
                }
            }
            let homonym_sigs = if skip_bare_spawn_homonym {
                [None, None, None, None]
            } else {
                [
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(simple).cloned()),
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.lookup_method(simple).cloned()),
                    self.signature_registry.get_signature(simple).cloned(),
                    self.signature_registry.lookup_method(simple).cloned(),
                ]
            };
            if let Some(refreshed) =
                crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(lookup_ref).cloned()),
                    if import_alias {
                        None
                    } else {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.get_signature(callee_name).cloned())
                    },
                    homonym_sigs[0].clone(),
                    if import_alias {
                        None
                    } else {
                        self.global_signature_registry
                            .as_ref()
                            .and_then(|g| g.lookup_method(callee_name).cloned())
                    },
                    homonym_sigs[1].clone(),
                    if import_alias {
                        None
                    } else {
                        self.signature_registry.get_signature(callee_name).cloned()
                    },
                    homonym_sigs[2].clone(),
                    if import_alias {
                        None
                    } else {
                        self.signature_registry.lookup_method(callee_name).cloned()
                    },
                    homonym_sigs[3].clone(),
                    Some(sig.clone()),
                ])
            {
                let ridx = refreshed.arg_param_index(arg_index);
                let current_pidx = sig.arg_param_index(arg_index);
                let current_mut = matches!(
                    sig.param_ownership.get(current_pidx),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                ) || sig
                    .param_types
                    .get(current_pidx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)));
                let refreshed_mut = matches!(
                    refreshed.param_ownership.get(ridx),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                ) || refreshed
                    .param_types
                    .get(ridx)
                    .is_some_and(|t| matches!(t, Type::MutableReference(_)));
                if refreshed.emitted_rust_ref_params.is_some()
                    || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &refreshed, ridx,
                    )
                    || refreshed.param_types.get(ridx).is_some_and(|t| {
                        crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    })
                    || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &refreshed, ridx,
                    )
                {
                    // AST Owned stubs must not overwrite a live MutBorrowed contract
                    // (`apply_rotation(t: &mut Transform)`).
                    if !(current_mut
                        && !refreshed_mut
                        && crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            &refreshed, ridx,
                        ))
                    {
                        sig = refreshed;
                    }
                }
            }
        }

        // Final associated-call refresh: importer stubs may carry all-false
        // `emitted_rust_ref_params` while the defining module published `[true]`.
        if let Some(refreshed) = self.refresh_call_site_signature_for_arg(
            if let Some(rt) = receiver_type_name {
                self.resolve_method_function_signature(
                    rt,
                    method_simple,
                    user_arg_count.unwrap_or(arg_index + 1),
                )
            } else {
                None
            },
            callee_name,
            arg_index,
        ) {
            sig = refreshed;
        }
        // Body-converged `&str` refresh must not undo trait owned `string` contracts
        // (`authenticate(email: string)` → never `&request.email`).
        if let Some(global) = self.global_signature_registry.as_ref() {
            crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                global,
                method_simple,
                &mut sig,
            );
            sig =
                crate::codegen::rust::call_signature_resolution::finalize_call_site_signature(sig);
        }
        crate::codegen::rust::signature_promotion::restore_stdlib_collection_key_contract(
            &mut sig,
            Some(callee_name),
        );
        if let Some(recv) = crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
            callee_name,
            receiver_type_name,
            &sig,
        ) {
            let map_qualified = format!("{recv}::{}", method_simple);
            crate::codegen::rust::signature_promotion::restore_stdlib_collection_key_contract(
                &mut sig,
                Some(&map_qualified),
            );
        }
        // Lexical identity is final: the refreshes above read bare-name keys, and a same-named function of another
        // module (`draft(string, string)` beside this file's `draft(int, int)`) is never this call's callee.
        if let Some(own) = own.as_ref().filter(|o| !o.declares_same_function(&sig)) {
            sig = own.clone();
        }
        if receiver_type_name.is_none() && !self.is_import_alias_cross_crate_call(callee_name) {
            sig =
                crate::codegen::rust::signature_promotion::local_user_fn_beats_runtime_std_homonym(
                    registry,
                    callee_name,
                    sig,
                );
            self.sync_call_sig_from_preregistered_free_fn_emission(callee_name, &mut sig);
        }

        // leaf-name homonyms (`AudioChannel::new`) — caller-module affinity is
        // final after refresh/prefer_method/global bare-key challenges, which otherwise
        // re-poison formals (i32 → String → `.to_string()`).
        if crate::codegen::rust::call_signature_resolution::is_type_qualified_associated_call(
            callee_name,
        ) {
            let arg_count = user_arg_count.unwrap_or(arg_index + 1);
            if let Some((receiver_ty, method)) = callee_name.rsplit_once("::") {
                if let Some(affinity_sig) =
                    self.lookup_method_signature_on_receiver_type(receiver_ty, method, arg_count)
                {
                    sig = affinity_sig;
                }
            }
        }
        // Affinity can re-select a body-converged impl; trait AST `string` is last writer.
        crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
            &self.signature_registry,
            method_simple,
            &mut sig,
        );
        if let Some(global) = self.global_signature_registry.as_ref() {
            crate::codegen::rust::call_signature_resolution::apply_trait_owned_string_call_site_contracts(
                global,
                method_simple,
                &mut sig,
            );
        }

        // Constraint write-back: MutBorrowed + bare T (including Copy aggregates)
        // becomes MutableReference so expected ownership is MutRef, not owned-mut.
        crate::codegen::rust::signature_promotion::wrap_converged_borrow_param_types(&mut sig);

        let mut param_idx = sig.arg_param_index(arg_index);
        let mut expected = safety_type_from_signature_param(&sig, param_idx);
        if sig
            .formal_param_type(param_idx)
            .or_else(|| sig.param_types.get(param_idx))
            .is_some_and(crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait)
        {
            expected.ownership = OwnedType::Owned;
        }
        if (crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(&sig, param_idx)
            || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                &sig, param_idx,
            )
            || crate::ir::emission_contract::plain_string_formal_passes_owned_at_call_site(
                &sig, param_idx,
            )
            || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &sig, param_idx,
            ))
            && !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
        {
            if let Some(bare) = crate::ir::signature_bridge::bare_wj_formal_type(&sig, param_idx) {
                expected = crate::ir::signature_bridge::safety_type_from_parser_type(
                    bare,
                    Some(crate::analyzer::OwnershipMode::Owned),
                );
            }
        }
        // Demoted Custom/`&T` emit: prefer Ref expected so owned locals Borrow.
        // Runs after owned-user-type promotion so emission flags win over bare Custom Owned.
        if crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
            && !Self::sig_arg_confirms_owned_emission(&sig, arg_index)
        {
            expected.ownership = OwnedType::Ref(Region::fresh(13));
        }
        if collecting_ref_vec {
            if let Some(rt) = self.current_function_return_type.as_ref() {
                let elem_ref: Option<&Type> = rt.vec_element_type();
                if let Some(Type::Reference(inner) | Type::MutableReference(inner)) = elem_ref {
                    expected = safety_type_from_parser_type(
                        &Type::Reference(inner.clone()),
                        Some(crate::analyzer::OwnershipMode::Borrowed),
                    );
                }
            }
        }
        // Match-arm owned String payloads borrow as &str at *shared-ref* text callees.
        // Owned WJ `string` formals (`generate_page(markdown: string)`) must still move.
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.match_arm_bindings.contains(name.as_str()) {
                let expects_shared_text =
                    crate::ir::signature_bridge::call_site_wants_shared_text_ref(&sig, param_idx);
                if expects_shared_text {
                    expected.base = BaseType::String;
                    expected.ownership = OwnedType::Ref(Region::fresh(12));
                }
            }
        }
        let callee_module = crate::codegen::rust::stdlib_method_traits::resolve_runtime_std_module(
            callee_name.split("::").next().unwrap_or(""),
            receiver_type_name,
        );
        let inferred_arg_type = self.infer_expression_type(arg_expr);
        let runtime_param_type = sig
            .formal_param_type(param_idx)
            .or(inferred_arg_type.as_ref());
        if let Some(formal_ty) = runtime_param_type {
            if crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                registry,
                callee_name,
                Some(&sig),
                arg_index,
            ) {
                if crate::codegen::rust::types::is_windjammer_text_type(formal_ty) {
                    expected.base = BaseType::String;
                }
                expected.ownership = OwnedType::Ref(Region::fresh(7));
            } else if crate::codegen::rust::string_utilities::param_is_rust_str_ref(formal_ty) {
                expected.base = BaseType::String;
                expected.ownership = OwnedType::Ref(Region::fresh(5));
            }
        }
        if sig.param_types.get(param_idx).is_some_and(|t| {
            crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
        }) && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
            &sig, param_idx,
        ) || !crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
            &sig, param_idx,
        ))
        {
            expected.base = BaseType::String;
            expected.ownership = OwnedType::Ref(Region::fresh(5));
        } else if matches!(
            sig.param_ownership.get(param_idx),
            Some(crate::analyzer::OwnershipMode::Borrowed)
        ) {
            let formal = sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx));
            if formal.is_some_and(|t| {
                matches!(t, Type::Custom(_))
                    && !crate::codegen::rust::types::is_windjammer_text_type(t)
                    && !self.is_type_copy(t)
            }) {
                expected.ownership = OwnedType::Ref(Region::fresh(12));
            }
        } else if let Some(ownership) = sig.param_ownership.get(param_idx).copied() {
            use crate::analyzer::OwnershipMode;
            // Region(8): shared Borrowed only — never demote MutBorrowed/`&mut T` to Ref.
            if matches!(ownership, OwnershipMode::Borrowed)
                && crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
                    &sig, arg_index,
                )
            {
                // Scanned runtime AsRef/&str formals: keep owned WJ text as Ref at call site.
                if crate::codegen::rust::types::is_windjammer_text_type(
                    sig.formal_param_type(param_idx)
                        .or_else(|| sig.param_types.get(param_idx))
                        .unwrap_or(&Type::String),
                ) || runtime_param_type
                    .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
                {
                    expected.base = BaseType::String;
                }
                expected.ownership = OwnedType::Ref(Region::fresh(8));
            }
        }
        if crate::codegen::rust::stdlib_method_traits::method_arg_expects_rust_str_ref_from_sig(
            &sig,
            arg_index,
        ) && !crate::codegen::rust::call_site_borrow::expression_is_copy_literal(arg_expr)
        {
            // `str::find` / `contains` / … take `Pattern` (`&str`, `char`, …).
            // String literals are already `&str`; owned `String` needles need `&`.
            expected.base = BaseType::String;
            expected.ownership = OwnedType::Ref(Region::fresh(9));
        } else if {
            let key_receiver =
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    &sig,
                );
            self.is_collection_key_lookup_at_site(
                &sig,
                arg_index,
                key_receiver.as_deref(),
            )
        } || (arg_index == 0
            && receiver_is_set
            && crate::codegen::rust::stdlib_method_traits::method_arg_expects_borrowed_reference_from_sig(
                &sig, arg_index,
            ))
        {
            // Map/set lookup formals are always `&K` at the call site. Even when the
            // caller binding is already `&str` / `&T`, keep expected=Ref so Identity
            // wins (`.get(key)`) — not Owned (which would spuriously `.to_string()`).
            expected.ownership = OwnedType::Ref(Region::fresh(4));
        } else if !matches!(expected.ownership, OwnedType::Ref(_))
            && !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
            && crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                &sig, arg_index,
            )
            && matches!(expected.base, BaseType::String | BaseType::Custom(_))
            && !crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
                &sig, arg_index,
            )
        {
            expected.ownership = OwnedType::Owned;
        }
        // Registry-aware Copy aggregate → owned callee formal (regression-060 `through: Lsn`).
        if let Expression::Identifier { name, .. } = arg_expr {
            let caller_copy_aggregate = self.current_function_params.iter().any(|p| {
                p.name == *name
                    && self.is_type_copy(&p.type_)
                    && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
            });
            if caller_copy_aggregate {
                let callee_copy_owned =
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    ) || sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|flags| flags.get(param_idx))
                        .copied()
                        == Some(false)
                        || sig
                            .formal_param_type(param_idx)
                            .or_else(|| sig.param_types.get(param_idx))
                            .is_some_and(|t| {
                                let bare = match t {
                                    Type::Reference(inner) | Type::MutableReference(inner) => {
                                        inner.as_ref()
                                    }
                                    other => other,
                                };
                                self.is_type_copy(bare)
                                    && !crate::type_classification::is_copy_pass_by_value_formal(
                                        bare,
                                    )
                            });
                if callee_copy_owned
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &sig, param_idx,
                    )
                {
                    if let Some(bare) =
                        crate::ir::signature_bridge::bare_wj_formal_type(&sig, param_idx)
                    {
                        expected = crate::ir::signature_bridge::safety_type_from_parser_type(
                            bare,
                            Some(crate::analyzer::OwnershipMode::Owned),
                        );
                    }
                }
            }
        }
        let actual = self.infer_actual_safety_type(arg_expr, prepared_arg.as_str());
        let thin_wrap_into_string_formal = matches!(
            arg_expr,
            Expression::Identifier { name, .. } if self.into_string_formal_params.contains(name)
        );
        let mut kind = compute_coercion(&actual, &expected);
        // P3.580: `Fn`/`fn(...)` handlers (Server::serve) may run many times — outer
        // non-Copy captures passed to Owned formals must `.clone()` (E0507 on move).
        // Driven by formal trait kind (`Fn`/`FnMut`/fn-ptr vs `FnOnce`), not callee name.
        if matches!(kind, CoercionKind::Identity | CoercionKind::Borrow)
            && matches!(expected.ownership, OwnedType::Owned)
            && matches!(actual.ownership, OwnedType::Owned)
        {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.closure_multi_invoke_captures
                    && self.in_user_written_closure
                    && !self.user_closure_params.contains(name)
                    && !prepared_arg.contains(".clone()")
                    && !self.call_arg_is_copy_identity(
                        arg_expr,
                        sig.formal_param_type(param_idx)
                            .or_else(|| sig.param_types.get(param_idx)),
                    )
                {
                    kind = CoercionKind::Clone;
                }
            }
        }
        // Language-level `.to_string()` / `.string()` on a non-text receiver must stay
        // a conversion even when generate_expression dropped the suffix and types
        // already say Owned String (Borrow would emit `&self.rows`).
        if crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
            arg_expr,
        ) && crate::ir::coercion::is_string_base(&expected.base)
            && !prepared_arg.ends_with(".to_string()")
            && !prepared_arg.ends_with(".to_owned()")
        {
            kind = CoercionKind::ToOwnedString;
        }
        // P3.402: Copy literals (incl. char) must pass by value — never Borrow→`&'.'` (a `&mut` formal takes a temporary).
        if matches!(kind, CoercionKind::Borrow)
            && crate::codegen::rust::call_site_borrow::expression_is_copy_literal(arg_expr)
        {
            kind = CoercionKind::Identity;
        }
        // P3.635 / Copy scalar bindings into owned Copy formals must move
        // (`get_label(label)`), never Borrow → `&label` into `label: i64`. Finalize
        // peels are skipped when `ir_cutover.call_sites` is on — fix here.
        // Skip collection-key sites (`HashMap::get`) — those need `&Q` even for Copy keys.
        if matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow) {
            let key_receiver =
                crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                    callee_name,
                    receiver_type_name,
                    &sig,
                );
            let is_ck =
                self.is_collection_key_lookup_at_site(&sig, arg_index, key_receiver.as_deref());
            if !is_ck {
                if let Expression::Identifier { name, .. } = arg_expr {
                    if self.binding_is_copy_pass_by_value_scalar(name)
                        || self
                            .current_function_params
                            .iter()
                            .any(|p| p.name == *name && self.is_type_copy(&p.type_))
                    {
                        let owned_copy_slot = Self::sig_arg_confirms_owned_emission(&sig, arg_index)
                            || crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                                &sig,
                                arg_index,
                            );
                        if owned_copy_slot {
                            kind = CoercionKind::Identity;
                        }
                    }
                }
            }
        }
        // unit keywords / `Value::None` are constructors — never `.clone()`.
        if matches!(kind, CoercionKind::Clone)
            && (matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if name == "None"
                        || name == "true"
                        || name == "false"
                        || name.ends_with("::None")
                        || crate::type_classification::is_enum_variant_constructor_path(name)
            ) || crate::codegen::rust::expression_utilities::is_unit_constructor_rust_text(
                prepared_arg.as_str(),
            ))
        {
            kind = CoercionKind::Identity;
            if let Some(base) = prepared_arg.strip_suffix(".clone()") {
                prepared_arg = base.to_string();
            }
        }
        // Copy cast targets must not receive trailing `.clone()` at call sites.
        if matches!(kind, CoercionKind::Clone)
            && matches!(arg_expr, Expression::Cast { type_, .. } if self.is_type_copy(type_))
        {
            kind = CoercionKind::Identity;
            if let Some(base) = prepared_arg.strip_suffix(".clone()") {
                prepared_arg = base.to_string();
            }
        }
        // Copy scalars *and* aggregates (BatchHandle / Vec3): Clone is never required.
        if matches!(kind, CoercionKind::Clone)
            && self.call_arg_is_copy_identity(
                arg_expr,
                sig.formal_param_type(param_idx)
                    .or_else(|| sig.param_types.get(param_idx)),
            )
        {
            kind = CoercionKind::Identity;
            if let Some(base) = prepared_arg.strip_suffix(".clone()") {
                prepared_arg = base.to_string();
            }
        }
        // eco wj-toml: demoted `&str` into owned `String` must `.to_string()`, not `.clone()`.
        if matches!(kind, CoercionKind::Clone)
            && crate::ir::coercion::is_string_base(&expected.base)
            && matches!(expected.ownership, OwnedType::Owned)
            && matches!(actual.ownership, OwnedType::Ref(_))
            && crate::ir::coercion::is_string_base(&actual.base)
        {
            kind = CoercionKind::ToOwnedString;
        }
        if matches!(kind, CoercionKind::Clone)
            && crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
            && !Self::sig_arg_confirms_owned_emission(&sig, arg_index)
            && !crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                &sig,
                arg_index,
            )
        {
            kind = CoercionKind::Borrow;
        }
        // Custom demotion: owned binding into demoted `&T` at emit must Borrow
        // even without `.clone()` (Clone→Borrow above only covers cloned args).
        if matches!(kind, CoercionKind::Identity)
            && crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
            && !Self::sig_arg_confirms_owned_emission(&sig, arg_index)
            && !crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                &sig,
                arg_index,
            )
            && !prepared_arg.starts_with('&')
            && !prepared_arg.starts_with("&mut ")
            // `idx as usize` into Vec::remove Owned usize — never promote to Borrow
            // (`&idx as usize` / `&(idx as usize)` are both wrong).
            && !matches!(
                arg_expr,
                Expression::Cast { type_, .. }
                    if crate::codegen::rust::type_casting::type_is_usize(type_)
                        || self.is_type_copy(type_)
            )
        {
            kind = CoercionKind::Borrow;
        }
        // Pub `impl Into<String>` forwards (wj-mime): move once — never `.clone()` / `&`.
        if thin_wrap_into_string_formal
            && matches!(
                kind,
                CoercionKind::Clone
                    | CoercionKind::ToOwnedString
                    | CoercionKind::Borrow
                    | CoercionKind::MutBorrow
            )
        {
            kind = CoercionKind::Identity;
        }
        let key_receiver_for_coercion =
            crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
                callee_name,
                receiver_type_name,
                &sig,
            );
        if self.is_collection_key_lookup_at_site(
            &sig,
            arg_index,
            key_receiver_for_coercion.as_deref(),
        ) {
            // Always borrow keys into HashMap/BTreeMap::get/contains_key (&Q), including
            // Copy scalars that earlier Identity'd for owned wrapper formals (P3.635).
            if matches!(
                kind,
                CoercionKind::ToOwnedString | CoercionKind::Clone | CoercionKind::Identity
            ) {
                kind = CoercionKind::Borrow;
            }
            expected.ownership = OwnedType::Ref(Region::fresh(4));
        }
        let explicit_move_closure = matches!(
            arg_expr,
            Expression::Binary {
                op: crate::parser::BinaryOp::Or,
                left,
                ..
            } if matches!(
                &**left,
                Expression::Identifier { name, .. } if name == "move"
            )
        );
        if matches!(arg_expr, Expression::Closure { .. })
            || explicit_move_closure
            || sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(
                    crate::codegen::rust::stdlib_method_traits::formal_is_rust_closure_trait,
                )
        {
            kind = CoercionKind::Identity;
            expected.ownership = OwnedType::Owned;
        }
        // `rows[i]` / `self.field` into owned non-Copy formals: clone when the root cannot
        // move (shared/`&mut self`, or WJ bare `self` that emits `&self`). Owned/`mut self`
        // can move the field — do not invent Clone from the name `self`.
        // Nested paths (`self.config.public_base_url`) use root-behind-ref, not only
        // direct `self.field` (P3.584 / notes-api dispatch).
        let field_from_borrowed_self = matches!(arg_expr, Expression::FieldAccess { .. })
            && self.field_access_root_is_behind_reference(arg_expr)
            && self.extract_root_identifier(arg_expr).as_deref() == Some("self");
        // Shared-ref at emit only — analyzer `Borrowed` alone must not demote Clone→Borrow
        // for bare owned Vec formals (`contains(items.clone())`, not `&items`).
        // Stale `emitted_rust_ref_params` must not block Clone when emission confirms owned
        // (P3.583: `decode_records(self.bytes)` under `&self` → `.clone()` into `Vec<u8>`).
        let callee_wants_shared =
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
                || crate::ir::signature_bridge::call_site_expects_shared_borrow(&sig, param_idx);
        let owned_emission_confirmed = Self::sig_arg_confirms_owned_emission(&sig, arg_index);
        let block_clone_for_shared = callee_wants_shared && !owned_emission_confirmed;
        if matches!(expected.ownership, OwnedType::Owned)
            && !prepared_arg.ends_with(".clone()")
            && !block_clone_for_shared
            && (matches!(arg_expr, Expression::Index { .. })
                || (matches!(arg_expr, Expression::FieldAccess { .. })
                    && (self.field_access_root_is_behind_reference(arg_expr)
                        || field_from_borrowed_self)))
        {
            // Fail closed when field type inference is missing: owned non-Copy bases
            // (`Vec`, `Custom`, maps, …) need `.clone()`, not only `String`/`Custom`.
            let elem_needs_clone = self.infer_expression_type(arg_expr).map_or_else(
                || !crate::ir::coercion::is_copy_base(&expected.base),
                |t| {
                    let bare = match &t {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    !self.is_type_copy(bare)
                },
            );
            if elem_needs_clone {
                kind = CoercionKind::Clone;
            }
        } else if block_clone_for_shared
            && matches!(kind, CoercionKind::Clone)
            && (matches!(arg_expr, Expression::Index { .. })
                || matches!(arg_expr, Expression::FieldAccess { .. })
                || matches!(arg_expr, Expression::Identifier { .. }))
        {
            kind = CoercionKind::Borrow;
        }
        // Already-owned text / literals into `&str` stay Identity (deref-coerce).
        // User-written Display `.to_string()` must keep ToOwnedString — Identity
        // then Borrow emits `&self.rows` (not `&self.rows.to_string()`).
        if matches!(kind, CoercionKind::ToOwnedString)
            && !crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
                arg_expr,
            )
            && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
                || (crate::codegen::rust::types::is_windjammer_text_type(
                    sig.formal_param_type(param_idx)
                        .or_else(|| sig.param_types.get(param_idx))
                        .unwrap_or(&Type::String),
                ) && matches!(
                    sig.param_ownership.get(param_idx),
                    Some(crate::analyzer::OwnershipMode::Borrowed)
                ))
                || self.ir_callee_arg_expects_shared_borrow(
                    registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    local_sig,
                ))
        {
            kind = CoercionKind::Identity;
        }
        // Already-emitted `&mut T` formals reborrow into MutBorrowed slots as
        // Identity — never stack `&mut csr` (`&&mut T`, P3.681 method passthrough).
        if matches!(kind, CoercionKind::MutBorrow) {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.identifier_already_mut_ref(name) {
                    kind = CoercionKind::Identity;
                    prepared_arg = self.bare_mut_ref_arg(arg_expr, prepared_arg);
                }
            }
        }
        if matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow) {
            if let Expression::Identifier { name, .. } = arg_expr {
                let caller_copy_aggregate = self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && self.is_type_copy(&p.type_)
                        && !crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
                });
                if caller_copy_aggregate {
                    let callee_copy_owned = crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    ) || sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|flags| flags.get(param_idx))
                        .copied()
                        == Some(false)
                        || sig
                            .formal_param_type(param_idx)
                            .or_else(|| sig.param_types.get(param_idx))
                            .is_some_and(|t| {
                                let bare = match t {
                                    Type::Reference(inner) | Type::MutableReference(inner) => {
                                        inner.as_ref()
                                    }
                                    other => other,
                                };
                                self.is_type_copy(bare)
                                    && !crate::type_classification::is_copy_pass_by_value_formal(
                                        bare,
                                    )
                            });
                    if callee_copy_owned
                        && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            &sig, param_idx,
                        )
                    {
                        kind = CoercionKind::Identity;
                    }
                }
            }
        }
        if matches!(kind, CoercionKind::Clone)
            && matches!(expected.ownership, OwnedType::Ref(_))
            && crate::ir::coercion::is_string_base(&expected.base)
            && matches!(actual.ownership, OwnedType::Owned | OwnedType::Copy)
        {
            kind = CoercionKind::Borrow;
        }
        if crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
            && (crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
                &sig, arg_index,
            ) || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &sig, param_idx,
            ) || self.ir_callee_arg_expects_shared_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                local_sig,
            ))
            && matches!(kind, CoercionKind::Clone | CoercionKind::ToOwnedString)
        {
            kind = CoercionKind::Identity;
        }
        // Field-extract callees can move an *owned* arg; never demote Clone when the
        // arg place is behind `&self` / `&mut self` (P3.584: `fetch_note(self.store)`).
        if matches!(kind, CoercionKind::Clone)
            && self.callee_param_field_extracts_by_name(callee_name, arg_index)
            && !matches!(
                arg_expr,
                Expression::FieldAccess { .. } | Expression::Index { .. }
            )
            && !self.field_access_root_is_behind_reference(arg_expr)
        {
            kind = CoercionKind::Identity;
        }
        if matches!(kind, CoercionKind::Clone) {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.in_user_written_closure && self.user_closure_params.contains(name) {
                    if self.ir_sig_arg_expects_shared_borrow(&sig, arg_index) {
                        kind = CoercionKind::Borrow;
                    } else {
                        kind = CoercionKind::Identity;
                    }
                }
            }
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            let runtime_needs_borrow =
                crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    registry,
                    callee_name,
                    Some(&sig),
                    arg_index,
                );
            if self.binding_emits_as_rust_shared_ref(name)
                && matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow)
                && !runtime_needs_borrow
            {
                kind = CoercionKind::Identity;
            }
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            let collects_ref_vec = crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                self.current_function_return_type.as_ref(),
            );
            let is_borrowed_loop_elem = self.borrowed_iterator_vars.contains(name)
                || (collects_ref_vec
                    && self.local_var_types.get(name).is_some_and(|t| {
                        matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    }));
            // `&T` loop elems into an owned formal must keep Clone (`Vec::push`,
            // `HashMap::insert`). Drop Clone only when the formal is already a
            // shared borrow — the binding is `&T` and another `&` would double-borrow.
            if is_borrowed_loop_elem
                && matches!(kind, CoercionKind::Clone)
                && self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
            {
                kind = CoercionKind::Identity;
            }
            if matches!(kind, CoercionKind::Clone) {
                let this_arg_expects_borrow =
                    self.ir_sig_arg_expects_shared_borrow(&sig, arg_index);
                let arg_is_current_fn_param =
                    self.current_function_params.iter().any(|p| p.name == *name);
                if this_arg_expects_borrow && arg_is_current_fn_param {
                    // Demoted `&str` formals pass bare; owned `String` formals need `&`.
                    if self.emitted_rust_ref_formals.contains(name)
                        || self.identifier_already_ref(name)
                        || self.inferred_borrowed_params.contains(name)
                    {
                        kind = CoercionKind::Identity;
                    } else {
                        kind = CoercionKind::Borrow;
                    }
                }
            }
        }
        // Demoted `&str` formals: strip stale `.clone()` and borrow the binding.
        // Keeping Identity here leaves `json.clone()` into `&str` (E0308 / wasteful).
        // Never strip explicit user `.clone()` — .
        if prepared_arg.ends_with(".clone()")
            && matches!(kind, CoercionKind::Borrow)
            && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || sig.param_types.get(param_idx).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                }))
            && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr)
        {
            prepared_arg = prepared_arg.trim_end_matches(".clone()").to_string();
        }
        // NOTE: do NOT demote Borrow→Identity on `.clone()` for other shared-ref
        // formals. Auto-clone leaves `map.clone()` while expected
        // is `&Map`; keep Borrow and let the strip below peel to `&map`.
        if matches!(kind, CoercionKind::Clone) {
            let formal_ty = sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx));
            if formal_ty.is_some_and(|t| self.is_type_copy(t)) {
                // Owned Copy formal: `&T` auto-copies at the call site — no `.clone()`.
                kind = CoercionKind::Identity;
                if let Some(base) = prepared_arg.strip_suffix(".clone()") {
                    prepared_arg = base.to_string();
                }
            } else if let Some(ty) = self.infer_expression_type(arg_expr) {
                let pointee = match &ty {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                if self.is_type_copy(pointee) {
                    kind = CoercionKind::Identity;
                    if let Some(base) = prepared_arg.strip_suffix(".clone()") {
                        prepared_arg = base.to_string();
                    }
                }
            } else if let Expression::Unary {
                op: crate::parser::UnaryOp::Deref,
                operand,
                ..
            } = arg_expr
            {
                if self.expression_is_copy(operand)
                    || self.infer_expression_type(operand).is_some_and(|t| {
                        matches!(
                            t,
                            Type::Reference(inner) | Type::MutableReference(inner)
                                if self.is_type_copy(inner.as_ref())
                        )
                    })
                {
                    kind = CoercionKind::Identity;
                }
            }
        }
        if matches!(kind, CoercionKind::Deref | CoercionKind::StripBorrow) {
            if let Expression::Identifier { name, .. } = arg_expr {
                if self.copy_match_payload_binding(name)
                    && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
                {
                    kind = CoercionKind::Identity;
                }
            }
            // Copy field access is already a value in Rust (`item.quantity` → i32).
            // Never Borrow into an owned Copy formal (`&item.quantity` → E0308).
            if matches!(arg_expr, Expression::FieldAccess { .. })
                && self.expression_is_copy(arg_expr)
                && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
            {
                kind = CoercionKind::Identity;
            }
        }
        if matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow)
            && matches!(arg_expr, Expression::FieldAccess { .. })
            && self.expression_is_copy(arg_expr)
            && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
        {
            kind = CoercionKind::Identity;
        }
        // Explicit `*binding` / `(*binding).field` on Copy: Rust auto-borrows — no `&*` /
        // `&(binding).field` (auto_ref_deref_copy_test).
        if crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow)
        {
            let callee_formal_is_copy = sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(|t| {
                    let bare = match t {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    };
                    self.is_type_copy(bare)
                });
            if callee_formal_is_copy || self.expression_is_copy(arg_expr) {
                kind = CoercionKind::Identity;
            } else if let Expression::Unary { operand, .. } = arg_expr {
                if self
                    .infer_expression_type(operand)
                    .as_ref()
                    .is_some_and(|t| {
                        matches!(t, Type::Reference(inner) | Type::MutableReference(inner)
                        if self.is_type_copy(inner.as_ref()))
                    })
                {
                    kind = CoercionKind::Identity;
                }
            }
        }
        // Borrow coercion on `binding.clone()` / `self.field.clone()` → `&binding` /
        // `&self.field` (clone-before-borrow is redundant for shared-ref formals).
        // Never strip explicit user `.clone()` at call sites.
        if prepared_arg.ends_with(".clone()")
            && matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow)
            && matches!(
                arg_expr,
                Expression::Identifier { .. } | Expression::FieldAccess { .. }
            )
            && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr)
        {
            prepared_arg = prepared_arg.trim_end_matches(".clone()").to_string();
        }
        if matches!(kind, CoercionKind::Borrow | CoercionKind::MutBorrow)
            && matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.match_arm_bindings.contains(name.as_str())
            )
            && !prepared_arg.starts_with('&')
        {
            let binding_is_copy = self
                .infer_expression_type(arg_expr)
                .is_some_and(|t| match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => {
                        self.is_type_copy(inner.as_ref())
                    }
                    other => self.is_type_copy(&other),
                });
            if !binding_is_copy {
                prepared_arg = format!("&{prepared_arg}");
            }
        }
        // Ambiguous `Type::method` signatures (two modules define `Emitter::new` with
        // different param types): do not auto-cast int→float from the winning sig.
        // Copy autoderef already yields the expected width (`*r` for `&i32` → `i32`).
        if prepared_arg.starts_with('*')
            && matches!(expected.ownership, OwnedType::Owned | OwnedType::Copy)
        {
            // Autoderef of a Copy ref already yields the formal width — drop
            // redundant `as i32` (`double(*r as i32)` → `double(*r)`).
            for suffix in [" as i32", " as i64", " as u32", " as u64"] {
                if let Some(base) = prepared_arg.strip_suffix(suffix) {
                    prepared_arg = base.to_string();
                    break;
                }
            }
            if matches!(kind, CoercionKind::NumericCast(_)) {
                kind = CoercionKind::Identity;
            }
        }
        if matches!(kind, CoercionKind::NumericCast(_)) {
            let method = callee_name.rsplit("::").next().unwrap_or(callee_name);
            let type_name = receiver_type_name.or_else(|| {
                callee_name
                    .rsplit_once("::")
                    .map(|(q, _)| q)
                    .filter(|q| q.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            });
            let qualified = type_name.map(|tn| format!("{tn}::{method}"));
            if self.should_skip_int_to_float_auto_cast_with_global(
                type_name,
                method,
                qualified.as_deref().or(Some(callee_name)),
            ) || self.has_collision_with_global(callee_name)
                || qualified
                    .as_ref()
                    .is_some_and(|k| self.has_collision_with_global(k))
            {
                kind = CoercionKind::Identity;
            }
        }
        let mut resolved_kind = kind;
        // callee temps autoborrow into `&T` / `&Vec<T>` — never `&callee()`.
        let call_temp_autoborrow = matches!(
            arg_expr,
            Expression::Call { .. } | Expression::MethodCall { .. }
        );
        let owned_clone_temp = prepared_arg.ends_with(".clone()")
            || prepared_arg.ends_with(".to_string()")
            || prepared_arg.ends_with(".to_owned()");
        // P3.621: owned `String` / WJ text into demoted `&str` needs explicit `&`
        // (`handle(method_label(...))`). Rustc does not autoborrow a by-value
        // `String` into `&str` — only `&String` deref-coerces.
        let owned_text_into_str_ref = crate::ir::coercion::is_string_base(&actual.base)
            && matches!(
                actual.ownership,
                OwnedType::Owned | OwnedType::Copy | OwnedType::Inferred
            )
            && crate::ir::coercion::is_string_base(&expected.base)
            && matches!(expected.ownership, OwnedType::Ref(_));
        // Call temps that rustc can autoborrow (`encode_startup()`) stay Identity.
        // Owned `.clone()` into Custom `&T` does not autoborrow (encode_line).
        let rust_autoborrows_temp = call_temp_autoborrow
            && !(owned_clone_temp && !crate::ir::coercion::is_string_base(&expected.base))
            && !owned_text_into_str_ref;
        if rust_autoborrows_temp && matches!(resolved_kind, CoercionKind::Borrow) {
            resolved_kind = CoercionKind::Identity;
        }
        let coerced = matches!(resolved_kind, CoercionKind::Clone).then(|| self.owned_copy_of_view_arg(arg_expr, &prepared_arg)).flatten().unwrap_or_else(|| apply_coercion(&resolved_kind, prepared_arg.as_str(), Target::Rust));
        let mut coerced = self.finalize_ir_call_arg(arg_expr, prepared_arg.as_str(), &coerced);

        // IR contract pass: when Identity was forced above but `expected` is still Ref,
        // re-apply borrow from SafetyType (not the legacy should_borrow decision tree).
        let user_explicit_deref =
            crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr);
        if !user_explicit_deref {
            crate::ir::coercion::enforce_ownership_contract_on_coerced_arg_with_force_owned(
                &mut coerced,
                &actual,
                &expected,
                false,
                rust_autoborrows_temp,
                false,
            );
        }
        // Copy field projections (`item.quantity`) are values — strip a stale `&` when the
        // formal is owned Copy (not a shared-ref slot). Prevents `&i32` into `i32` (E0308).
        if matches!(arg_expr, Expression::FieldAccess { .. })
            && self.expression_is_copy(arg_expr)
            && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced).to_string();
        }
        let arg_binding_already_rust_ref = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.identifier_binding_already_rust_ref(name)
        );
        if arg_binding_already_rust_ref {
            // IR Ref / shared auto-borrow may already have prefixed `&` onto an
            // emitted `&mut T` / `&T` binding (`take_in_edges(&csr)` → `&&mut`).
            coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced).to_string();
        }
        // Stale multipass metadata may infer borrow for plain `string` formals on user
        // free functions that actually emit owned `String` (circular-dep convergence).
        // Never suppress mut-borrow when the slot expects `&mut T`.
        if receiver_type_name.is_none()
            && {
                let registry_lookup = self.signature_lookup_callee_name(callee_name);
                crate::codegen::rust::call_site_borrow::skip_stale_borrow_on_owned_user_free_fn_with_global(
                    &self.signature_registry,
                    self.global_signature_registry.as_deref(),
                    callee_name,
                    &sig,
                    param_idx,
                    arg_index,
                    registry_lookup.as_ref(),
                )
            }
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && !self.ir_sig_arg_expects_mut_borrow(&sig, arg_index)
        {
            coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced).to_string();
        }
        // Shared-ref slots: stale owned-string metadata must not leave `binding.clone()` / `&field.clone()`.
        if coerced.ends_with(".clone()")
            && !coerced.starts_with("&mut ")
            && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr)
            && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || sig
                    .emitted_rust_ref_params
                    .as_ref()
                    .and_then(|flags| flags.get(param_idx))
                    .copied()
                    == Some(true))
        {
            if coerced.starts_with('&') {
                coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                    .to_string();
            }
            crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
            if !coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(
                    &mut coerced,
                );
            }
        } else if (coerced.ends_with(".clone()")
            || coerced.ends_with(".to_string()")
            || coerced.ends_with(".to_owned()"))
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            // `String.clone()` deref-coerces to `&str`. Custom `&T` must keep `&item.clone()`.
            && crate::ir::coercion::rust_owned_temp_deref_coerces_into_shared_ref(&expected)
        {
            coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced).to_string();
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.in_user_written_closure
                && self.user_closure_params.contains(name)
                && self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                coerced = format!("&{coerced}");
            }
        }
        if !(matches!(arg_expr, Expression::Identifier { name, .. }
            if self.in_user_written_closure && self.user_closure_params.contains(name))
            && !matches!(arg_expr, Expression::Closure { .. })
            && self.ir_sig_arg_expects_shared_borrow(&sig, arg_index))
            && {
                let registry_lookup = self.signature_lookup_callee_name(callee_name);
                crate::codegen::rust::call_site_borrow::skip_stale_borrow_on_owned_user_free_fn_with_global(
                    &self.signature_registry,
                    self.global_signature_registry.as_deref(),
                    callee_name,
                    &sig,
                    param_idx,
                    arg_index,
                    registry_lookup.as_ref(),
                )
            }
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            coerced = coerced[1..].to_string();
        }
        if self.ir_callee_arg_expects_mut_borrow(
            registry,
            callee_name,
            arg_index,
            user_arg_count,
            Some(&sig),
        ) && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
            && self.arg_fills_mut_slot(arg_expr, &sig, arg_index)
            && !coerced.starts_with("&mut ")
        {
            crate::codegen::rust::expression_utilities::apply_mut_borrow_coercion(
                arg_expr,
                &mut coerced,
                &self.current_function_params,
                &self.inferred_mut_borrowed_params,
                true,
            );
        }
        if self.ir_sig_arg_expects_shared_borrow(&sig, arg_index) {
            if coerced.starts_with("&mut ") {
                coerced = format!(
                    "&{}",
                    crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                );
            } else if !coerced.starts_with('&')
                && !arg_binding_already_rust_ref
                && !matches!(actual.ownership, OwnedType::Ref(_))
                && matches!(
                    arg_expr,
                    Expression::Identifier { .. } | Expression::FieldAccess { .. }
                )
            {
                coerced = crate::ir::target_encodings::rust_shared_borrow(&coerced);
            }
        }
        // Owned effective formals must not keep a stale `&` / `&mut` from earlier passes
        // (Copy aggregates and non-Copy deps like AppDeps emit `mut deps: AppDeps`).
        // Never peel when this slot expects mut-borrow (`fill_grid(grid: &mut VoxelGrid)`),
        // including when codegen already recorded the slot in `function_emitted_mut_arg_indices`
        // but a stale Owned refresh is what `sig` currently holds.
        let mut_arg_emitted = self
            .function_emitted_mut_arg_indices
            .get(callee_name)
            .or_else(|| self.function_emitted_mut_arg_indices.get(&sig.name))
            .is_some_and(|indices| indices.contains(&arg_index));
        let expects_mut_here = mut_arg_emitted
            || self.ir_sig_arg_expects_mut_borrow(&sig, arg_index)
            || self.ir_callee_arg_expects_mut_borrow(
                registry,
                callee_name,
                arg_index,
                user_arg_count,
                Some(&sig),
            );
        if !expects_mut_here {
            let peel_sig =
                self.refreshed_call_site_sig_for_arg(registry, callee_name, arg_index, &sig);
            let peel_pidx = peel_sig.arg_param_index(arg_index);
            if !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &peel_sig, peel_pidx,
            ) && !self.ir_sig_arg_expects_shared_borrow(&peel_sig, arg_index)
                && (crate::ir::signature_bridge::call_site_expects_owned_pass(&peel_sig, peel_pidx)
                    || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &peel_sig, peel_pidx,
                    )
                    || crate::ir::emission_contract::plain_string_formal_passes_owned_at_call_site(
                        &peel_sig, peel_pidx,
                    ))
                && (coerced.starts_with("&mut ")
                    || (coerced.starts_with('&') && !coerced.starts_with("&mut ")))
                {
                    coerced =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                            .to_string();
                }
        } else if !expects_mut_here
            && matches!(
                crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                    &sig, arg_index,
                ),
                crate::analyzer::OwnershipMode::Owned,
            )
            && coerced.starts_with("&mut ")
        {
            coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced).to_string();
        }
        // Belt-and-suspenders: owned Copy aggregates pass by value at call sites.
        // Use registry-aware `is_type_copy` (Lsn, PartId, …) — pure analysis only knows
        // primitives and would miss user Copy aggregates (regression-060 `is_at_or_before`).
        // Do not strip `&mut` when the callee emits `&mut T` (Copy + MutBorrowed PlayerState).
        if coerced.starts_with("&mut ")
            || (coerced.starts_with('&') && !coerced.starts_with("&mut "))
        {
            let callee_bare = sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .map(|t| match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                });
            if let Some(bare) = callee_bare {
                if self.is_type_copy(bare)
                    && !crate::type_classification::is_copy_pass_by_value_formal(bare)
                    && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
                    && !self.ir_sig_arg_expects_mut_borrow(&sig, arg_index)
                {
                    coerced =
                        crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                            .to_string();
                }
            }
        }

        // Method-registry / global converged signatures must win over stale call-site
        // metadata (dogfood `engine.put` delegation, forward refs to later impl methods).
        self.apply_registry_borrow_to_call_arg(
            &mut coerced,
            arg_expr,
            receiver_type_name,
            method_simple,
            arg_index,
            user_arg_count,
        );

        // `apply_registry_borrow_to_call_arg` may re-apply stale `&` from global stubs;
        // Copy-aggregate caller→callee must stay by-value (regression-060).
        self.peel_copy_aggregate_caller_into_owned_callee(
            &mut coerced,
            arg_expr,
            callee_name,
            &sig,
            arg_index,
            receiver_type_name,
            false,
        );

        // Final owned-contract enforcement after registry re-borrow (dogfood), …)` while formal emits owned `mut deps: AppDeps`).
        // Never strip when this slot is a confirmed shared-ref formal (`&str` / `&T`).
        // Never strip `&mut` when the slot expects mut-borrow.
        let expects_mut = matches!(
            crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg(
                &sig, arg_index,
            ),
            crate::analyzer::OwnershipMode::MutBorrowed,
        ) || sig
            .param_types
            .get(param_idx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)));
        let peel_sig = self.refreshed_call_site_sig_for_arg(registry, callee_name, arg_index, &sig);
        let peel_pidx = peel_sig.arg_param_index(arg_index);
        if !expects_mut
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &peel_sig, peel_pidx,
            )
            && !self.ir_sig_arg_expects_shared_borrow(&peel_sig, arg_index)
            && (crate::ir::signature_bridge::call_site_expects_owned_pass(&peel_sig, peel_pidx)
                || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &peel_sig, peel_pidx,
                )
                || crate::ir::emission_contract::plain_string_formal_passes_owned_at_call_site(
                    &peel_sig, peel_pidx,
                ))
            && (coerced.starts_with("&mut ")
                || (coerced.starts_with('&') && !coerced.starts_with("&mut ")))
            {
                coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                    .to_string();
            }

        // Stale registry MutBorrowed must not become `&mut` when the slot is shared-ref.
        if coerced.starts_with("&mut ")
            && (self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
                || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&sig, param_idx)
                || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &sig, param_idx,
                ))
        {
            coerced = format!(
                "&{}",
                crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
            );
        }
        // Already-emitted `&T` formals must not grow a second `&` (LsmEngine::get → engine.get).
        // Also cover analyzer-inferred / Phase-2 `&str` formals (`identifier_already_ref`).
        if let Expression::Identifier { name, .. } = arg_expr {
            if (self.emitted_rust_ref_formals.contains(name)
                || self.binding_emits_as_rust_shared_ref(name)
                || self.identifier_already_ref(name)
                || self.str_ref_optimized_params.contains(name.as_str()))
                && !self.collection_key_owned_params.contains(name.as_str())
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && coerced != name.as_str()
            {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced);
                if base == name.as_str() || base.starts_with(name.as_str()) {
                    coerced = base.to_string();
                }
            }
        }

        let mut coerced = self.finish_runtime_std_call_arg(
            callee_name,
            arg_index,
            arg_expr,
            coerced,
            Some(&sig),
            receiver_type_name,
        );
        if thin_wrap_into_string_formal {
            while coerced.starts_with("&mut ") {
                coerced = coerced["&mut ".len()..].trim().to_string();
            }
            while coerced.starts_with('&') {
                coerced = coerced[1..].trim().to_string();
            }
            crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
            if !coerced.ends_with(".into()")
                && !coerced.ends_with(".to_string()")
                && !coerced.ends_with(".to_owned()")
            {
                coerced = format!("{coerced}.into()");
            }
        }
        if coerced.ends_with(".clone()") {
            let this_arg_expects_borrow = self.ir_sig_arg_expects_shared_borrow(&sig, arg_index);
            let this_arg_expects_mut = self.ir_sig_arg_expects_mut_borrow(&sig, arg_index);
            let preserve_explicit =
                crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr);
            // Mut formals: always strip — `&mut x.clone()` is never a valid lvalue.
            // Shared formals: preserve explicit user `.clone()`.
            if this_arg_expects_mut || !preserve_explicit {
                match arg_expr {
                    Expression::Identifier { name, .. } => {
                        let arg_is_fn_param =
                            self.current_function_params.iter().any(|p| p.name == *name);
                        if self.borrowed_iterator_vars.contains(name)
                        && self.current_function_return_type.as_ref().is_some_and(|rt| {
                            matches!(rt, Type::Vec(inner) if matches!(**inner, Type::Reference(_) | Type::MutableReference(_)))
                        })
                    {
                        crate::codegen::rust::expression_utilities::strip_trailing_clone(
                            &mut coerced,
                        );
                    } else if this_arg_expects_mut
                        || (arg_is_fn_param && this_arg_expects_borrow)
                    {
                        // Locals reused into demoted `&mut Vec` must keep the binding
                        // (`&mut data`), not a clone temp.
                        crate::codegen::rust::expression_utilities::strip_trailing_clone(
                            &mut coerced,
                        );
                    }
                    }
                    Expression::FieldAccess { object, .. } => {
                        // `&mut place.field` / `&place.field` — never `&mut place.field.clone()`.
                        if this_arg_expects_mut
                            || (this_arg_expects_borrow
                                && matches!(
                                    &**object,
                                    Expression::Identifier { name, .. } if name == "self"
                                ))
                        {
                            crate::codegen::rust::expression_utilities::strip_trailing_clone(
                                &mut coerced,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        let pidx = sig.arg_param_index(arg_index);
        let simple_callee = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let callee_sig = callee_name
            .rsplit_once("::")
            .and_then(|(rt, method)| {
                self.resolve_method_function_signature(
                    rt,
                    method,
                    user_arg_count.unwrap_or(arg_index + 1),
                )
            })
            .or_else(|| {
                self.signature_registry.get_signature(callee_name).cloned()
                // Never fall back to the bare method name for `module::fn` /
                // `Type::method` — that matches unrelated homonyms
                // (e.g. rendering_api::draw_text for draw::draw_text).
            })
            .unwrap_or(sig.clone());
        let callee_pidx = callee_sig.arg_param_index(arg_index);
        let runtime_std_needs_borrow =
            crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                registry,
                callee_name,
                Some(&callee_sig),
                arg_index,
            ) || {
                let inferred = self.infer_expression_type(arg_expr);
                crate::codegen::rust::stdlib_method_traits::runtime_std_call_arg_needs_auto_borrow(
                    callee_module,
                    simple_callee,
                    Some(&callee_sig),
                    arg_index,
                    inferred.as_ref(),
                    arg_expr,
                    receiver_type_name,
                )
            };
        if !matches!(
            resolved_kind,
            CoercionKind::Identity
                | CoercionKind::Borrow
                | CoercionKind::MutBorrow
                | CoercionKind::ToOwnedString
                | CoercionKind::Clone
        )
            && crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&callee_sig, callee_pidx)
            && !runtime_std_needs_borrow
            && !(crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                && crate::codegen::rust::stdlib_method_traits::runtime_or_str_ref_formal_skips_literal_owned(
                    Some(&callee_sig),
                    arg_index,
                ))
        {
            let callee_borrows_text = self.ir_sig_arg_expects_shared_borrow(&callee_sig, arg_index)
                || callee_sig.param_types.get(callee_pidx).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                });
            if !callee_borrows_text {
            let skip_clone_for_user_closure_param = matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.in_user_written_closure && self.user_closure_params.contains(name)
            );
            if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                coerced = coerced[1..].to_string();
            }
            if skip_clone_for_user_closure_param {
                if self.ir_sig_arg_expects_shared_borrow(&callee_sig, arg_index)
                    && !coerced.starts_with('&')
                    && !coerced.starts_with("&mut ")
                {
                    coerced = format!("&{coerced}");
                }
                // User closure params pass through unchanged (e.g. |e| predicate(e)).
            } else if matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.identifier_already_ref(name)
                        || self.emitted_rust_ref_formals.contains(name)
            ) && !coerced.ends_with(".clone()")
            {
                let formal_is_copy = callee_sig
                    .formal_param_type(callee_pidx)
                    .is_some_and(|t| self.is_type_copy(t));
                let callee_borrows_text = self.ir_sig_arg_expects_shared_borrow(&callee_sig, arg_index)
                    || callee_sig.param_types.get(callee_pidx).is_some_and(|t| {
                        crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    });
                let callee_accepts_ref_reborrow = callee_borrows_text
                    || callee_sig.param_types.get(callee_pidx).is_some_and(|t| {
                        matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    })
                    || self.ir_sig_arg_expects_shared_borrow(&callee_sig, arg_index)
                    || self.ir_sig_arg_expects_mut_borrow(&callee_sig, arg_index);
                if !formal_is_copy && !callee_accepts_ref_reborrow {
                    if matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.for_loop_borrow_needed.contains(name)
                    ) {
                        let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                            &coerced,
                        );
                        coerced = if base.starts_with('&') {
                            base.to_string()
                        } else {
                            format!("&{base}")
                        };
                    } else {
                        coerced = format!("{}.clone()", coerced.trim_start_matches('&'));
                    }
                }
            } else if !coerced.ends_with(".clone()") {
                let skip_user_closure_param = matches!(
                    arg_expr,
                    Expression::Identifier { name, .. }
                        if self.in_user_written_closure && self.user_closure_params.contains(name)
                );
                if skip_user_closure_param {
                    // Preserve user-written closure bodies (e.g. |e| predicate(e)).
                } else {
                let skip_iter_ref_collect = matches!(arg_expr, Expression::Identifier { name, .. }
                    if self.borrowed_iterator_vars.contains(name)
                        && self.current_function_return_type.as_ref().is_some_and(|rt| {
                            matches!(rt, Type::Vec(inner) if matches!(**inner, Type::Reference(_) | Type::MutableReference(_)))
                        }));
                if !skip_iter_ref_collect {
                let callee_borrows_text = self.ir_sig_arg_expects_shared_borrow(&callee_sig, arg_index)
                    || callee_sig.param_types.get(callee_pidx).is_some_and(|t| {
                        crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                    });
                if !callee_borrows_text {
                    let actual = self.infer_actual_safety_type(arg_expr, coerced.as_str());
                    let expected = safety_type_from_signature_param(&callee_sig, callee_pidx);
                    if matches!(
                        compute_coercion(&actual, &expected),
                        CoercionKind::Clone
                    ) && !coerced.ends_with(".to_string()")
                        && !coerced.ends_with(".to_owned()")
                        && !self.call_arg_is_copy_identity(
                            arg_expr,
                            callee_sig
                                .formal_param_type(callee_pidx)
                                .or_else(|| callee_sig.param_types.get(callee_pidx)),
                        )
                    {
                        if matches!(
                            arg_expr,
                            Expression::Identifier { name, .. }
                                if self.for_loop_borrow_needed.contains(name)
                        ) {
                            let base = crate::codegen::rust::expression_utilities::borrow_base_expr(
                                &coerced,
                            );
                            if !base.starts_with('&') {
                                coerced = format!("&{base}");
                            } else {
                                coerced = base.to_string();
                            }
                        } else {
                            coerced = self.owned_copy_of_view_arg(arg_expr, &coerced).unwrap_or_else(|| format!("{}.clone()", coerced.trim_start_matches('&')));
                        }
                    }
                }
                }
                }
            }
            }
        }
        let _ = pidx;
        // Strip redundant `.clone()` on Copy formals/bindings (scalars *and* aggregates).
        if coerced.ends_with(".clone()") {
            let formal_ty = sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx));
            if self.call_arg_is_copy_identity(arg_expr, formal_ty) {
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
            }
        }
        if coerced.ends_with(".clone()") {
            let callee_wants_mut = self.ir_sig_arg_expects_mut_borrow(&callee_sig, arg_index)
                || self.ir_callee_arg_expects_mut_borrow(
                    registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(&callee_sig),
                );
            if callee_wants_mut {
                if let Expression::Identifier { name, .. } = arg_expr {
                    let arg_is_fn_param =
                        self.current_function_params.iter().any(|p| p.name == *name);
                    if arg_is_fn_param
                        && (self.emitted_rust_ref_formals.contains(name)
                            || self.identifier_binding_already_rust_ref(name))
                        && !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(
                            arg_expr,
                        )
                    {
                        crate::codegen::rust::expression_utilities::strip_trailing_clone(
                            &mut coerced,
                        );
                    }
                }
            }
        }
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && !crate::codegen::rust::stdlib_method_traits::runtime_or_str_ref_formal_skips_literal_owned(
            Some(&sig),
            arg_index,
        )
            && crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &sig, param_idx,
            )
            && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                &sig, param_idx,
            )
            && !crate::ir::signature_bridge::call_site_expects_owned_pass(&sig, param_idx)
            && !crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                &sig, arg_index,
            )
            && sig
            .param_type_for_arg(arg_index)
            .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_string_ref)
        {
            let base = coerced.trim_start_matches('&');
            let owned = if crate::codegen::rust::string_utilities::already_owned_string_expr(base)
            {
                base.to_string()
            } else {
                crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(base)
            };
            return Some(format!("&{owned}"));
        }
        // Plain WJ `string` formals emit owned `String` even when multipass left stale
        // `Borrowed` ownership (cross-file analysis before defining-module codegen).
        // Signature-driven only — no method-name heuristics.
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && !self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &sig,
                sig.arg_param_index(arg_index),
            )
            && (crate::codegen::rust::string_utilities::string_literal_needs_to_string(
                &sig, arg_index,
            ) || crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                &sig, arg_index,
            ))
            && !crate::codegen::rust::string_utilities::already_owned_string_expr(&coerced)
        {
            return Some(
                crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                    coerced.trim_start_matches('&'),
                ),
            );
        }
        let callee_has_ownership_collision =
            crate::codegen::rust::call_signature_resolution::has_ownership_collision_for_call(
                self,
                callee_name,
            );
        let collision_blocks_autoborrow = callee_has_ownership_collision
            && crate::codegen::rust::call_signature_resolution::ownership_collision_blocks_autoborrow(
                callee_name,
            );
        if !collision_blocks_autoborrow {
            crate::codegen::rust::string_utilities::finalize_borrowed_text_call_site_arg(
                Some(&sig),
                arg_index,
                receiver_type_name,
                arg_expr,
                &mut coerced,
                arg_binding_already_rust_ref,
            );
        }
        // Forward-ref: owned caller binding → callee `&T` when registry encodes borrow.
        if let Expression::Identifier { name, .. } = arg_expr {
            let fresh_sig = callee_name.rsplit_once("::").and_then(|(rt, method)| {
                let rt = if rt == "Self" {
                    self.current_struct_name
                        .clone()
                        .unwrap_or_else(|| rt.to_string())
                } else {
                    rt.to_string()
                };
                self.resolve_method_function_signature(
                    rt.as_str(),
                    method,
                    user_arg_count.unwrap_or(arg_index + 1),
                )
            });
            let borrow_sig = fresh_sig.as_ref().unwrap_or(&sig);
            let borrow_idx = borrow_sig.arg_param_index(arg_index);
            let body_refs: Vec<&Statement<'ast>> =
                self.current_function_body.to_vec();
            let binding_is_text_param = self.current_function_params.iter().any(|p| {
                p.name == *name && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
            });
            let binding_is_vec_local = self.local_var_types.get(name).is_some_and(|t| {
                t.is_vec_type()
            });
            let binding_used_as_read_local =
                self.param_used_as_read_operand(body_refs.as_slice(), name);
            let callee_wants_shared =
                crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    borrow_sig, borrow_idx,
                );
            let callee_emits_owned =
                self.ir_callee_arg_emits_owned_contract(
                    &self.signature_registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(&sig),
                ) || self.global_signature_registry.as_ref().is_some_and(|g| {
                    self.ir_callee_arg_emits_owned_contract(
                        g,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(&sig),
                    )
                });
            let local_shadows_owned_formal = self.local_owned_binding_shadows_formal(name);
            let callee_owned_text_formal =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    borrow_sig, borrow_idx,
                ) || (borrow_sig
                    .formal_param_type(borrow_idx)
                    .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
                    && borrow_sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|flags| flags.get(borrow_idx).copied())
                        == Some(false));
            let local_reuse_after = self.local_binding_reused_after_current_statement(name);
            if !collision_blocks_autoborrow
                && !local_shadows_owned_formal
                && !coerced.starts_with('&')
                && !coerced.ends_with(".clone()")
                && !self.emitted_rust_ref_formals.contains(name)
                && !self.inferred_borrowed_params.contains(name)
                && (binding_is_text_param || binding_used_as_read_local || binding_is_vec_local)
                && callee_wants_shared
                && !callee_emits_owned
                && !callee_owned_text_formal
                && !(local_reuse_after
                    && (callee_owned_text_formal
                        || self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
                        || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                            borrow_sig, borrow_idx,
                        )))
            {
                coerced = format!("&{coerced}");
            }
            if local_reuse_after
                && binding_is_text_param
                && !coerced.starts_with('&')
                && !callee_emits_owned
                && (self.ir_sig_arg_expects_shared_borrow(borrow_sig, arg_index)
                    || borrow_sig
                        .formal_param_type(borrow_idx)
                        .or_else(|| borrow_sig.param_types.get(borrow_idx))
                        .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref))
            {
                coerced = format!("&{coerced}");
            }
        }
        // Caller-owned text binding → user free-fn callee without confirmed `&str` emission:
        // strip stale multipass `&` (`foo(String)` calling `bar(&x)`). Skip method calls
        // (String::contains etc.) where the library API genuinely expects `&str`.
        if receiver_type_name.is_none()
            && !callee_name.contains("::")
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
            && !sig
                .emitted_rust_ref_params
                .as_ref()
                .is_some_and(|flags| flags.get(param_idx).copied().unwrap_or(false))
            && matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if (self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    }) || self.local_var_types.get(name).is_some_and(|t| {
                        crate::codegen::rust::types::is_windjammer_text_type(t)
                    })) && !self.emitted_rust_ref_formals.contains(name)
            )
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            coerced = coerced[1..].to_string();
        }
        if collision_blocks_autoborrow {
            // Prefer codegen-refreshed registry entry — analyzer call-site stubs often
            // lack `emitted_rust_ref_params` while the defining-fn refresh has them
            // (`check(item: &Item)` after `fn check` body emission).
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            if let Some(refreshed) =
                crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
                    self.signature_registry.get_signature(callee_name).cloned(),
                    self.signature_registry.get_signature(simple).cloned(),
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(callee_name).cloned()),
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(simple).cloned()),
                    Some(sig.clone()),
                ])
            {
                let ridx = refreshed.arg_param_index(arg_index);
                if refreshed.emitted_rust_ref_params.is_some()
                    || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &refreshed, ridx,
                    )
                {
                    sig = refreshed;
                    param_idx = ridx;
                }
            }
            let emits_shared =
                crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx);
            if !emits_shared {
                // Homonym collisions (`check`, `process`, …) strip unsafe auto-borrow
                // when the callee contract is ambiguous across modules.
                while coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                    coerced = coerced[1..].to_string();
                }
                if !matches!(arg_expr, Expression::Index { .. }) {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
                }
            } else {
                let is_text_shared = crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
                    &sig, param_idx,
                ) || sig.param_types.get(param_idx).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::param_is_rust_str_ref(t)
                        || matches!(
                            t,
                            Type::Reference(inner)
                                if crate::codegen::rust::types::is_windjammer_text_type(inner)
                        )
                });
                if is_text_shared {
                    // Confirmed `&str`/`&String` under collision: keep `&`, drop owned
                    // literal coercion (string_literal_no_conversion / regression-048).
                    // Keep i32→String `.to_string()` (push_str of `self.rows.to_string()`).
                    self.peel_redundant_to_string_for_shared_ref(arg_expr, &mut coerced);
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
                }
                // Confirmed shared-ref Custom (`item: &Item`): ensure `&` survives
                // collision even when earlier IR/should_borrow skipped the prefix.
                if !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr)
                    && matches!(
                        arg_expr,
                        Expression::Identifier { .. } | Expression::FieldAccess { .. }
                    )
                {
                    let arg_already_rust_ref = matches!(
                        arg_expr,
                        Expression::Identifier { name, .. }
                            if self.identifier_binding_already_rust_ref(name)
                                || self.str_ref_optimized_params.contains(name.as_str())
                                || self.inferred_borrowed_params.contains(name)
                    );
                    if !arg_already_rust_ref {
                        // Drop owned-move artifacts introduced under stale collision
                        // stripping (`item.clone()` / `"lit".to_string()`).
                        if coerced.ends_with(".clone()") {
                            crate::codegen::rust::expression_utilities::strip_trailing_clone(
                                &mut coerced,
                            );
                        }
                        if is_text_shared {
                            self.peel_redundant_to_string_for_shared_ref(arg_expr, &mut coerced);
                        }
                        if !coerced.starts_with('&') {
                            coerced = format!("&{coerced}");
                        }
                    }
                }
            }
        }
        // Final IR ownership contract: strip spurious `&` when callee emits owned formals
        // (regression-056 keys_equal(Vec<u8>, Vec<u8>)), or add borrow when expected.
        self.enforce_call_site_ownership_contract(
            &mut coerced,
            arg_expr,
            &sig,
            param_idx,
            callee_name,
            arg_index,
        );
        self.peel_copy_aggregate_caller_into_owned_callee(
            &mut coerced,
            arg_expr,
            callee_name,
            &sig,
            arg_index,
            receiver_type_name,
            false,
        );
        if let Expression::Identifier { name, .. } = arg_expr {
            let binding_is_owned_string =
                self.local_var_types.get(name).is_some_and(|t| {
                    crate::codegen::rust::string_utilities::type_is_owned_string(t)
                }) || self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                        && !self.emitted_rust_ref_formals.contains(name)
                });
            if !self.match_arm_bindings.contains(name.as_str())
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
                && (self.caller_owned_non_copy_formal(name)
                    || self.local_binding_is_owned_non_copy(name)
                    || binding_is_owned_string)
                && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                ) || crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                    &sig, arg_index,
                ) || (binding_is_owned_string
                    && sig.formal_param_type(param_idx).is_some_and(|t| {
                        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            && crate::codegen::rust::types::is_windjammer_text_type(t)
                    })
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &sig, param_idx,
                    )))
                && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    &self.signature_registry,
                    callee_name,
                    Some(&sig),
                    arg_index,
                )
            {
                coerced = coerced.trim_start_matches('&').to_string();
            }
        }
        // After borrow stripping / collision clone-stripping: restore `.clone()` when
        // auto-clone analysis says this binding/path is moved and reused (regression-059).
        coerced = self.ensure_owned_move_clone_for_reuse(
            arg_expr,
            &coerced,
            &sig,
            param_idx,
            callee_name,
            arg_index,
        );
        // ensure_owned can re-append `.clone()` after Identity — peel unit/Copy.
        coerced =
            crate::codegen::rust::expression_utilities::strip_unit_constructor_clone(&coerced);
        if coerced.ends_with(".clone()")
            && (self.expression_is_copy(arg_expr)
                || self.call_arg_is_copy_identity(
                    arg_expr,
                    sig.formal_param_type(param_idx)
                        .or_else(|| sig.param_types.get(param_idx)),
                ))
        {
            if let Some(base) = coerced.strip_suffix(".clone()") {
                coerced = base.to_string();
            }
        }
        crate::codegen::rust::expression_utilities::collapse_redundant_clones(&mut coerced);
        let callee_accepts_str_ref =
            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
                || crate::ir::signature_bridge::call_site_expects_shared_borrow(&sig, param_idx)
                || sig
                    .formal_param_type(param_idx)
                    .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
                || (sig.has_self_receiver
                    && crate::ir::formal_predicates::formal_is_plain_windjammer_string(
                        &sig, param_idx,
                    )
                    && matches!(
                        sig.param_ownership.get(param_idx),
                        Some(crate::analyzer::OwnershipMode::Borrowed)
                    )
                    && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    )
                    && sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|f| f.get(param_idx))
                        .copied()
                        != Some(false));
        if callee_accepts_str_ref {
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr,
                &mut coerced,
            );
            // P3.637: demoted `&str` method formals need `&local` even on last-use
            // (Rust does not auto-borrow `String` into `&str`). Free and method sites.
            // Do not consult `local_should_move_into_owned_text_formal` here — that helper
            // assumes an owned-text formal; demoted `&str` always needs an explicit borrow.
            if !coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                let skip_shared_borrow = matches!(
                    arg_expr,
                    Expression::Identifier { .. }
                        if Self::sig_arg_confirms_owned_emission(&sig, arg_index)
                );
                if !skip_shared_borrow
                    && matches!(arg_expr, Expression::Identifier { .. })
                    && (self.ir_callee_arg_expects_shared_borrow(
                        registry,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(&sig),
                    ) || sig
                        .formal_param_type(param_idx)
                        .or_else(|| sig.param_types.get(param_idx))
                        .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
                        || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                            &sig, param_idx,
                        ))
                {
                    crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(
                        &mut coerced,
                    );
                }
            }
        } else if matches!(arg_expr, Expression::Identifier { .. })
            && !coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && !Self::sig_arg_confirms_owned_emission(&sig, arg_index)
            && (sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref)
                || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &sig, param_idx,
                )
                || (sig.has_self_receiver
                    && crate::ir::formal_predicates::formal_is_plain_windjammer_string(
                        &sig, param_idx,
                    )
                    && matches!(
                        sig.param_ownership.get(param_idx),
                        Some(crate::analyzer::OwnershipMode::Borrowed)
                    )
                    && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    )))
        {
            // P3.637: method call-site sig may still say WJ `string` while emission is
            // `&str` — still borrow owned locals (username/password into demoted formals).
            crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(&mut coerced);
        } else if coerced.ends_with(".to_string().clone()")
            || coerced.ends_with(".to_owned().clone()")
        {
            crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
        }
        if coerced.ends_with(".clone()") {
            if let Expression::Identifier { name, .. } = arg_expr {
                let collects_ref_vec =
                    crate::codegen::rust::types::return_type_is_vec_of_shared_refs(
                        self.current_function_return_type.as_ref(),
                    );
                if collects_ref_vec
                    && (self.borrowed_iterator_vars.contains(name)
                        || self.local_var_types.get(name).is_some_and(|t| {
                            matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        }))
                {
                    crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
                }
            }
        }
        // Match-arm owned String payloads: shared-ref text callees want `&binding`.
        // Owned WJ `string` formals must keep the move (no `&`).
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.match_arm_bindings.contains(name.as_str()) {
                let expects_shared_text =
                    crate::ir::signature_bridge::call_site_wants_shared_text_ref(&sig, param_idx);
                let expects_owned_text =
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    ) && sig.formal_param_type(param_idx).is_some_and(|t| {
                        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            && crate::codegen::rust::types::is_windjammer_text_type(t)
                    });
                if expects_owned_text {
                    if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                        coerced = coerced.trim_start_matches('&').to_string();
                    }
                } else if expects_shared_text {
                    if coerced.ends_with(".clone()") {
                        coerced = coerced[..coerced.len() - ".clone()".len()].to_string();
                    }
                    if !coerced.starts_with('&') {
                        coerced = format!("&{coerced}");
                    }
                }
            }
        }
        coerced =
            self.normalize_owned_copy_match_binding_call_arg(arg_expr, &coerced, &sig, arg_index);
        coerced = self.normalize_borrowed_iter_elem_for_owned_copy_scalar(
            arg_expr, &coerced, &sig, arg_index,
        );
        if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx) {
            self.peel_redundant_to_string_for_shared_ref(arg_expr, &mut coerced);
        }
        // `&str` / `&String` caller bindings → owned `String` formals need `.to_string()`
        // (types-crate `batch_column_i64(name: &str)` → `ArrowBatch::column_i64(name: String)`).
        if let Expression::Identifier { name, .. } = arg_expr {
            let caller_is_str_slice = self.str_ref_optimized_params.contains(name.as_str())
                || (self.emitted_rust_ref_formals.contains(name)
                    && self.current_function_params.iter().any(|p| {
                        p.name == *name
                            && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    }));
            let callee_wants_owned_string =
                crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                ) && sig.formal_param_type(param_idx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && crate::codegen::rust::types::is_windjammer_text_type(t)
                });
            if caller_is_str_slice
                && callee_wants_owned_string
                && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &sig, param_idx,
                )
                && !crate::ir::signature_bridge::call_site_expects_shared_borrow(&sig, param_idx)
                && !crate::codegen::rust::string_utilities::already_owned_string_expr(&coerced)
            {
                coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(
                    crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced),
                );
            }
        }
        // Recursive same-fn call into an owned formal emitted by *this* function:
        // strip stale `&` from analyzer/forward-ref borrow (ReBAC `policy: Policy`).
        // Must run last in apply_ir — reconcile also re-peels terminally.
        self.strip_recursive_owned_formal_stale_borrow(&mut coerced, arg_expr, callee_name);
        let callee_wants_shared_ref_formal = crate::codegen::rust::stdlib_method_traits::method_arg_expects_rust_str_ref_from_sig(
            &sig, arg_index,
        ) || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&sig, param_idx)
            || (sig
                .formal_param_type(param_idx)
                .or_else(|| sig.param_types.get(param_idx))
                .is_some_and(|t| matches!(t, Type::Reference(_)))
                && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                ))
            || receiver_type_name.is_some_and(|rt| {
                crate::codegen::rust::stdlib_method_traits::method_arg_expects_rust_str_ref_qualified(
                    method_simple,
                    Some(rt),
                    registry,
                    arg_index,
                )
            });
        let expects_str_ref = !self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
            && (callee_wants_shared_ref_formal
                || self.cross_crate_dep_arg_confirms_shared(callee_name, arg_index));
        if expects_str_ref {
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr,
                &mut coerced,
            );
        }
        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
            && coerced.ends_with(".to_string()")
            && (crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                &sig, arg_index,
            ) || crate::ir::signature_bridge::call_site_expects_owned_pass(&sig, param_idx))
        {
            coerced = coerced.trim_start_matches('&').to_string();
        }

        // Single IR finalize pass: collection keys + string literals (signature-driven).
        // Callers must not re-implement collection-key prefix/strip after apply_ir returns.
        self.finalize_ir_collection_key_arg(
            &mut coerced,
            arg_expr,
            callee_name,
            &sig,
            arg_index,
            receiver_type_name,
        );
        crate::codegen::rust::string_utilities::finalize_string_literal_call_site_arg(
            Some(&sig),
            arg_index,
            Some(method_simple),
            arg_expr,
            &mut coerced,
            receiver_type_name,
            Some(self.enum_variant_types.as_map()),
        );
        if self.is_collection_key_lookup_at_site(&sig, arg_index, receiver_type_name)
            && matches!(
                arg_expr,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            )
        {
            if coerced.ends_with(".to_string()") {
                if let Some(stripped) = coerced.strip_suffix(".to_string()") {
                    coerced = stripped.to_string();
                }
            }
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr,
                &mut coerced,
            );
        }

        if matches!(
            arg_expr,
            Expression::Literal {
                value: Literal::String(_),
                ..
            }
        ) && crate::codegen::rust::string_utilities::already_owned_string_expr(&coerced)
            && !self.is_collection_key_lookup_at_site(&sig, arg_index, receiver_type_name)
        {
            coerced = crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(&coerced);
        }

        if self.in_if_condition {
            if let Expression::Identifier { name, .. } = arg_expr {
                let body: Vec<_> = self.current_function_body.to_vec();
                let if_facade_forward_ref = self.current_fn_forward_ref_if_params.contains(name)
                    && self.param_used_in_if_with_condition_and_branches(&body, name);
                if !if_facade_forward_ref
                    && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    ) || Self::sig_arg_confirms_owned_emission(&sig, arg_index))
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &sig, param_idx,
                    )
                    && self
                        .current_function_params
                        .iter()
                        .any(|p| p.name == *name && !self.is_type_copy(&p.type_))
                    && !coerced.ends_with(".clone()")
                {
                    coerced = format!("{coerced}.clone()");
                }
            }
        }

        if crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr) {
            let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
            let refresh_keys = [callee_name.to_string(), simple.to_string()];
            // Importer stubs record `emitted_rust_ref_params = [false, …]`; defining-module
            // bare-pass demotion lives on the global registry — merge local first, global last.
            crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                &mut sig,
                registry,
                &refresh_keys,
            );
            if let Some(global) = self.global_signature_registry.as_ref() {
                crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                    &mut sig,
                    global,
                    &refresh_keys,
                );
            }
            if let Some(refreshed) =
                self.refresh_call_site_signature_for_arg(Some(sig.clone()), callee_name, arg_index)
            {
                sig = refreshed;
            }
            param_idx = sig.arg_param_index(arg_index);
        }

        coerced = self.own_clone_of_borrowed_text_arg(arg_expr, crate::codegen::rust::string_utilities::finalize_explicit_user_clone_call_site(
            arg_expr,
            arg_str,
            &coerced,
            Some(&sig),
            arg_index,
            &self.emitted_rust_ref_formals,
            &self.current_function_params,
        ));
        coerced = crate::codegen::rust::call_site_borrow::reconcile_explicit_user_clone_into_owned_vec_formal(
            self,
            arg_expr,
            coerced,
            &sig,
            arg_index,
        );

        // Borrowed for-loop elems into demoted `&str` callees: pass `item` (Rust
        // autoref), not `&item` (double-borrow / E0308 on owned loop variables).
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.borrowed_iterator_vars.contains(name)
                && self.ir_sig_arg_expects_shared_borrow(&sig, arg_index)
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                let base = crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced);
                if base == name.as_str() {
                    coerced = base.to_string();
                }
            }
        }

        // Terminal: codegen-owned formals beat stale borrow metadata on locals
        // (`encode_value(v)`, `display_text(color)`, `put(key.clone())` — not `&v` / `&key.clone()`).
        let forward_ref_keeps_borrow = matches!(
            arg_expr,
            Expression::Identifier { name, .. }
                if self.in_if_condition
                    && (self.current_fn_forward_ref_if_params.contains(name)
                        || self.current_fn_mixed_forwarder_params.contains(name))
        );
        if coerced.starts_with('&') && !coerced.starts_with("&mut ") && !forward_ref_keeps_borrow {
            let local_move_owned_text = matches!(
                arg_expr,
                Expression::Identifier { name, .. }
                    if self.local_should_move_into_owned_text_formal(name, &sig, arg_index)
            );
            let callee_emits_owned = local_move_owned_text
                || self.preregistered_free_call_arg_emits_owned(callee_name, arg_index)
                || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                )
                || self.ir_callee_arg_emits_owned_contract(
                    &self.signature_registry,
                    callee_name,
                    arg_index,
                    user_arg_count,
                    Some(&sig),
                )
                || self.global_signature_registry.as_ref().is_some_and(|g| {
                    self.ir_callee_arg_emits_owned_contract(
                        g,
                        callee_name,
                        arg_index,
                        user_arg_count,
                        Some(&sig),
                    )
                })
                || sig.formal_param_type(param_idx).is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                        && !crate::codegen::rust::stdlib_method_traits::is_map_type(t)
                        && !crate::codegen::rust::stdlib_method_traits::is_set_type(t)
                });
            if callee_emits_owned
                && !self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
                && !crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    registry,
                    callee_name,
                    Some(&sig),
                    arg_index,
                )
            {
                coerced = crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                    .to_string();
            }
        }

        self.maybe_borrow_vec_or_helper_from_global_metadata(
            &mut coerced,
            arg_expr,
            callee_name,
            arg_index,
            receiver_type_name,
            registry,
        );

        if let Expression::Identifier { name, .. } = arg_expr {
            if self.str_ref_optimized_params.contains(name)
                && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    &sig, param_idx,
                ) || crate::ir::signature_bridge::call_site_expects_shared_borrow(
                    &sig, param_idx,
                ))
            {
                crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
                if coerced.ends_with(".to_string()") {
                    coerced = name.clone();
                }
            }
            if self.local_owned_binding_shadows_formal(name)
                && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                    &sig, param_idx,
                )
                    || crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
                        &sig, arg_index,
                    ))
                && coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                coerced = coerced.trim_start_matches('&').to_string();
            }
        }
        if crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && coerced.starts_with("&*")
        {
            coerced = coerced[1..].to_string();
        } else if !crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && coerced.starts_with("&*")
        {
            // compiler must not emit `&*ident` for owned `string` into demoted
            // `&str` formals (match payloads / locals). Bare ident coerces via Deref.
            coerced = coerced.trim_start_matches("&*").to_string();
        } else if crate::codegen::rust::call_site_borrow::user_wrote_explicit_deref(arg_expr)
            && matches!(arg_expr, Expression::FieldAccess { .. })
            && coerced.starts_with('&')
            && !coerced.starts_with("&mut ")
        {
            coerced = coerced[1..].to_string();
        }

        // Terminal reconcile: for-loop iterable reuse and local owned-string moves.
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.for_loop_borrow_needed.contains(name)
                && !self.local_should_move_into_owned_text_formal(name, &sig, arg_index)
            {
                if self.inferred_borrowed_params.contains(name) {
                    coerced = name.clone();
                } else if coerced.ends_with(".clone()") {
                    let base = coerced
                        .trim_end_matches(".clone()")
                        .trim()
                        .trim_start_matches('&');
                    coerced = format!("&{base}");
                } else if !coerced.starts_with('&') {
                    coerced = format!(
                        "&{}",
                        crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                    );
                }
            } else {
                let is_caller_formal = self.current_function_params.iter().any(|p| p.name == *name);
                let local_owned_text = self.local_binding_is_windjammer_text(name)
                    || (!is_caller_formal
                        && self.infer_expression_type(arg_expr).is_some_and(|t| {
                            let bare = match &t {
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    inner.as_ref()
                                }
                                other => other,
                            };
                            crate::codegen::rust::types::is_windjammer_text_type(bare)
                        }));
                let reuse_after_move = !self.current_stmt_restores_binding_after_move(name)
                    && (self.auto_clone_analysis.as_ref().is_some_and(|a| {
                        a.needs_clone(name, self.current_statement_idx).is_some()
                    }) || {
                        let later: Vec<&Statement<'ast>> = self
                            .current_function_body
                            .iter()
                            .skip(self.current_statement_idx + 1)
                            .copied()
                            .collect();
                        !later.is_empty() && Self::variable_used_in_statements(&later, name)
                    });
                let callee_wants_owned_text =
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &sig, param_idx,
                    ) || (sig.formal_param_type(param_idx).is_some_and(|t| {
                        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            && crate::codegen::rust::types::is_windjammer_text_type(t)
                    }) && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        &sig, param_idx,
                    ) && sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|flags| flags.get(param_idx).copied())
                        != Some(true));
                if local_owned_text
                    && callee_wants_owned_text
                    && !self.into_string_formal_params.contains(name)
                {
                    if reuse_after_move {
                        let base =
                            crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                                .trim_end_matches(".clone()")
                                .trim()
                                .to_string();
                        if !base.ends_with(".clone()") {
                            coerced = format!("{base}.clone()");
                        } else {
                            coerced = base;
                        }
                    } else if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                        // P3.264: owned local into owned String formal — move, do not over-borrow.
                        coerced =
                            crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                                .to_string();
                    }
                }
            }
        }

        if let Expression::Identifier { name, .. } = arg_expr {
            let slot_sig =
                self.refreshed_call_site_sig_for_arg(registry, callee_name, arg_index, &sig);
            let slot_pidx = slot_sig.arg_param_index(arg_index);
            let callee_shared = crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                &slot_sig, slot_pidx,
            ) || slot_sig
                .formal_param_type(slot_pidx)
                .or_else(|| slot_sig.param_types.get(slot_pidx))
                .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref);
            let caller_owned_string_formal = self.current_function_params.iter().any(|p| {
                p.name == *name && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
            }) && !self.emitted_rust_ref_formals.contains(name)
                && !self.str_ref_optimized_params.contains(name.as_str())
                && !self.into_string_formal_params.contains(name);
            if let Some(cloned) =
                crate::codegen::rust::call_site_borrow::clone_reused_binding_for_owned_vec_formal(
                    self,
                    &slot_sig,
                    arg_index,
                    arg_expr,
                    &coerced,
                    Some(callee_name),
                )
            {
                coerced = cloned;
            } else if callee_shared
                && !Self::sig_arg_confirms_owned_emission(&slot_sig, arg_index)
                && !self.local_should_move_into_owned_text_formal(name, &slot_sig, arg_index)
                && !self.cross_crate_dep_arg_confirms_owned(callee_name, arg_index)
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && !self.identifier_binding_already_rust_ref(name)
                && !self.into_string_formal_params.contains(name)
                && (caller_owned_string_formal
                    || self.local_binding_reused_after_current_statement(name))
            {
                coerced = format!(
                    "&{}",
                    crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced)
                );
            }
        }
        coerced = crate::codegen::rust::call_site_borrow::normalize_explicit_deref_copy_operand(
            arg_expr, &coerced,
        );

        self.peel_fn_trait_or_closure_call_arg(
            &mut coerced,
            arg_expr,
            callee_name,
            &sig,
            arg_index,
        );

        if thin_wrap_into_string_formal {
            while coerced.starts_with("&mut ") {
                coerced = coerced["&mut ".len()..].trim().to_string();
            }
            while coerced.starts_with('&') {
                coerced = coerced[1..].trim().to_string();
            }
            crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut coerced);
            if !coerced.ends_with(".into()")
                && !coerced.ends_with(".to_string()")
                && !coerced.ends_with(".to_owned()")
            {
                coerced = format!("{coerced}.into()");
            }
        }

        if self.in_if_condition {
            if let Expression::Identifier { name, .. } = arg_expr {
                let body: Vec<_> = self.current_function_body.to_vec();
                if (self.current_fn_forward_ref_if_params.contains(name)
                    || self.current_fn_mixed_forwarder_params.contains(name))
                    && self.param_used_in_if_with_condition_and_branches(&body, name)
                    && self.caller_owned_non_copy_formal(name)
                {
                    if Self::sig_arg_confirms_owned_emission(&sig, arg_index)
                        || crate::codegen::rust::call_site_borrow::callee_formal_is_owned_vec_container(
                            &sig, param_idx,
                        )
                    {
                        if !coerced.ends_with(".clone()") {
                            coerced = format!("{coerced}.clone()");
                        }
                    } else if coerced.ends_with(".clone()") {
                        let base = coerced.trim_end_matches(".clone()").trim();
                        coerced = if base.starts_with('&') {
                            base.to_string()
                        } else {
                            format!("&{base}")
                        };
                    } else if coerced.starts_with("&mut ") {
                        coerced = format!(
                            "&{}",
                            crate::codegen::rust::expression_utilities::borrow_base_expr(&coerced),
                        );
                    } else if !coerced.starts_with('&') {
                        coerced = format!("&{coerced}");
                    }
                }
            }
        }

        if let Some(rt) = receiver_type_name {
            if let Some(resolved) = self.resolve_method_function_signature(
                rt,
                method_simple,
                user_arg_count.unwrap_or(arg_index + 1),
            ) {
                let ridx = resolved.arg_param_index(arg_index);
                let owned_user_slot =
                    crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                        &resolved, ridx,
                    ) || matches!(
                        resolved.param_ownership.get(ridx),
                        Some(crate::analyzer::OwnershipMode::Owned)
                    );
                let forwarding_borrow = self.ir_forwarding_borrow_param_at_call_site(
                    &resolved,
                    ridx,
                    arg_index,
                    receiver_type_name,
                    method_simple,
                );
                if owned_user_slot
                    && !forwarding_borrow
                    && !resolved
                        .param_types
                        .get(ridx)
                        .is_some_and(|t| matches!(t, Type::MutableReference(_)))
                    && (coerced.starts_with("&mut ") || coerced.starts_with('&'))
                {
                    coerced =
                        crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                            &coerced,
                        );
                }
            }
        }

        // Terminal: codegen-confirmed demoted `&str` / preregistered shared formals must
        // borrow owned caller params (`compare_identifiers` → `cmp_string(&left, &right)`).
        // Stale registry `param_types: Reference(str)` alone must not force borrow when
        // emission still owns `String` (P3.389 regression / join_path seed).
        if let Expression::Identifier { name, .. } = arg_expr {
            let lookup_callee = self.signature_lookup_callee_name(callee_name);
            let lookup_ref = lookup_callee.as_ref();
            let import_alias_resolved = self.import_fn_alias_map.contains_key(callee_name);
            let cross_crate_import =
                self.is_import_alias_cross_crate_call(callee_name) || lookup_ref != callee_name;
            let dep_emits_shared = (cross_crate_import || import_alias_resolved)
                && self.global_signature_registry.as_ref().is_some_and(|g| {
                    let dep_sig = if import_alias_resolved {
                        g.get_signature(lookup_ref)
                    } else {
                        let simple = lookup_ref.rsplit("::").next().unwrap_or(lookup_ref);
                        g.get_signature(lookup_ref)
                            .or_else(|| g.get_signature(simple))
                    };
                    dep_sig.is_some_and(|rs| {
                            let pidx = rs.arg_param_index(arg_index);
                            if matches!(
                                rs.param_ownership.get(pidx),
                                Some(crate::analyzer::OwnershipMode::Owned)
                            ) {
                                return false;
                            }
                            if rs.param_types.get(pidx).is_some_and(|t| {
                                matches!(t, crate::parser::Type::String)
                                    || matches!(
                                        t,
                                        crate::parser::Type::Custom(n)
                                            if n == "String"
                                    )
                            }) && rs
                                .emitted_rust_ref_params
                                .as_ref()
                                .and_then(|f| f.get(pidx))
                                != Some(&true)
                            {
                                return false;
                            }
                            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                rs, pidx,
                            ) && !crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(
                                rs, pidx,
                            )
                        })
                });
            let callee_wants_shared = if cross_crate_import || import_alias_resolved {
                dep_emits_shared
            } else {
                let registry_sig_shared = |reg: &SignatureRegistry| {
                    reg.get_signature(callee_name)
                        .or_else(|| reg.get_signature(lookup_ref))
                        .or_else(|| {
                            let simple = lookup_ref.rsplit("::").next().unwrap_or(lookup_ref);
                            reg.get_signature(simple)
                        })
                        .is_some_and(|rs| {
                            let pidx = rs.arg_param_index(arg_index);
                            crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                                rs, pidx,
                            )
                        })
                };
                registry_sig_shared(registry)
                    || self
                        .global_signature_registry
                        .as_ref()
                        .is_some_and(|g| registry_sig_shared(g))
                    || self.preregistered_free_call_arg_expects_borrow(callee_name, arg_index)
                    || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                        &sig, param_idx,
                    )
            };
            if callee_wants_shared
                && self.caller_owned_non_copy_formal(name)
                && !self.emitted_rust_ref_formals.contains(name)
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                coerced = format!("&{coerced}");
            } else if cross_crate_import
                && dep_emits_shared
                && !coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
            {
                // Path-dep metadata: honor dependency `Borrowed` / `emitted_rust_ref_params`
                // even when the caller formal was demoted to `&str` (explicit `&` at boundary).
                coerced = format!("&{coerced}");
            }
            // Peel IR over-borrow into owned String slots (wj-todo-cli → wj-validate
            // `require_nonempty(&field, &value)` → `(&field, value)`).
            if coerced.starts_with('&')
                && !coerced.starts_with("&mut ")
                && (self.cross_crate_dep_arg_confirms_owned(callee_name, arg_index)
                    || Self::sig_arg_confirms_owned_emission(&sig, arg_index))
            {
                coerced = crate::codegen::rust::expression_utilities::coerce_borrowed_arg_to_owned(
                    &coerced,
                );
            }

            // Already-demoted caller `&str` / `&T`: bare at shared-ref call sites.
            if self.caller_formal_emitted_shared_ref(name)
                && coerced == format!("&{name}")
                && !cross_crate_import
            {
                coerced = name.to_string();
            }

            let mut tmp = coerced.clone();
            if crate::codegen::rust::string_utilities::rewrite_borrowed_str_clone_to_to_string(
                &mut tmp,
                arg_expr,
                &self.emitted_rust_ref_formals,
                &self.current_function_params,
            ) {
                coerced = tmp;
            } else if self.emitted_rust_ref_formals.contains(name) && coerced.ends_with(".clone()")
            {
                // Text demotions: `&str` → owned String needs `.to_string()`.
                // P3.390: demoted `&Vec` / non-text must NEVER get `.to_string()` (E0599).
                // Shared-ref callees: strip stale auto-clone and pass the already-borrowed
                // binding. Owned callees: keep `.clone()` (demoted→owned).
                let is_text = self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                });
                if is_text {
                    coerced = format!("{}.to_string()", name);
                } else {
                    // Keep `.clone()` only when codegen confirmed owned emission.
                    // Bare Vec AST makes `callee_wants_shared` false — do not gate on it.
                    let mut live = sig.clone();
                    let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
                    let refresh_keys = [callee_name.to_string(), simple.to_string()];
                    crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                        &mut live,
                        registry,
                        &refresh_keys,
                    );
                    if let Some(global) = self.global_signature_registry.as_ref() {
                        crate::codegen::rust::signature_promotion::merge_registry_codegen_refresh_if_present(
                            &mut live,
                            global,
                            &refresh_keys,
                        );
                    }
                    let pidx = live.arg_param_index(arg_index);
                    let confirmed_owned_emit = live
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|f| f.get(pidx).copied())
                        == Some(false);
                    if !confirmed_owned_emit {
                        coerced = name.to_string();
                    }
                }
            }
        }

        crate::codegen::rust::string_utilities::rewrite_demoted_text_param_str_clones_in_rust_expr(
            &mut coerced,
            &self.emitted_rust_ref_formals,
            &self.str_ref_optimized_params,
            &self.inferred_borrowed_params,
            &self.current_function_params,
        );

        // Terminal: never leave `n as usize.clone()`.
        coerced =
            crate::codegen::rust::expression_utilities::sanitize_cast_trailing_clone(&coerced);

        self.peel_owned_literal_when_stdlib_expects_str_ref(
            callee_name,
            arg_index,
            arg_expr,
            &mut coerced,
        );

        Some(coerced)
    }
}
