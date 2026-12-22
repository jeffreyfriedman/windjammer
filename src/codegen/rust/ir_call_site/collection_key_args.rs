//! Collection-key lookup arguments: detect the lookup site and finalize the key argument before and after IR coercion.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// `stdlib_method_traits::is_map_shared_get_call` for a receiver in this unit: a type the unit declares is never
    /// the std map, whatever its name.
    pub(crate) fn is_std_map_shared_get_call(
        &self,
        method: &str,
        receiver_type: Option<&str>,
        registry: &crate::analyzer::SignatureRegistry,
    ) -> bool {
        if receiver_type.is_some_and(|rt| self.is_unit_declared_type(rt)) {
            return false;
        }
        crate::codegen::rust::stdlib_method_traits::is_map_shared_get_call(
            method,
            receiver_type,
            registry,
        )
    }

    /// `stdlib_method_traits::hashmap_key_method_signature_for_wrapper` for a receiver in this unit: a type the unit
    /// declares is never the std map (or a wrapper of it) whose key lookup that signature describes.
    pub(crate) fn std_map_key_signature_for_wrapper(
        &self,
        method: &str,
        receiver_type: Option<&str>,
    ) -> Option<crate::analyzer::FunctionSignature> {
        if receiver_type.is_some_and(|rt| self.is_unit_declared_type(rt)) {
            return None;
        }
        crate::codegen::rust::stdlib_method_traits::hashmap_key_method_signature_for_wrapper(
            method,
            receiver_type,
            &self.signature_registry,
        )
    }

    /// `stdlib_method_traits::method_is_map_key_qualified` for a receiver in this unit: a type the unit declares is
    /// never the std map whose key lookup that describes.
    pub(crate) fn is_std_map_key_method(&self, method: &str, receiver_type: Option<&str>) -> bool {
        !receiver_type.is_some_and(|rt| self.is_unit_declared_type(rt))
            && crate::codegen::rust::stdlib_method_traits::method_is_map_key_qualified(
                method,
                receiver_type,
                &self.signature_registry,
            )
    }

    /// `signature_promotion::restore_stdlib_collection_key_contract` for a receiver in this unit. `qualified_name`
    /// spells the receiver by its last segment (`Map::get`); `receiver_type`, when known, is the type as written and
    /// decides which `Map` that is.
    pub(crate) fn restore_std_collection_key_contract(
        &self,
        sig: &mut crate::analyzer::FunctionSignature,
        qualified_name: &str,
        receiver_type: Option<&str>,
    ) {
        fn leaf(path: &str) -> &str {
            let base = path.split('<').next().unwrap_or(path);
            base.rsplit([':', '.']).next().unwrap_or(base)
        }
        let declared = |owner: &str| {
            let written = receiver_type.filter(|rt| leaf(rt) == leaf(owner));
            self.is_unit_declared_type(written.unwrap_or(owner))
        };
        crate::codegen::rust::signature_promotion::restore_stdlib_collection_key_contract(
            sig,
            Some(qualified_name),
            &declared,
        );
    }

    pub(crate) fn is_collection_key_lookup_at_site(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
        receiver_type: Option<&str>,
    ) -> bool {
        // A receiver of a type this unit declares (`struct Map`) is never a std map: its key is passed as written.
        if receiver_type.is_some_and(|rt| self.is_unit_declared_type(rt)) {
            return false;
        }
        let pidx = sig.arg_param_index(arg_index);
        let would_be_ck =
            crate::codegen::rust::stdlib_method_traits::is_collection_key_lookup_with_project(
                sig,
                arg_index,
                receiver_type,
                self.global_signature_registry.as_deref(),
            );
        // Owned Custom formals (`MemoryEngine::get(key: Key)`) must not inherit map-key
        // borrow — but poisoned `HashMap::get(key: K)` / unknown-receiver `g.data.get`
        // must still classify as `&K` (P3.288). Only apply the owned escape when the
        // signature path would *not* otherwise be a collection-key lookup.
        if !would_be_ck
            && (crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx)
                || crate::codegen::rust::signature_promotion::bare_formal_is_owned_user_type(
                    sig, pidx,
                ))
        {
            return false;
        }
        if let Some(rt) = receiver_type {
            let base = rt.split('<').next().unwrap_or(rt);
            if !self.is_std_map_receiver(base)
                && !crate::type_classification::is_set_type_name(base)
            {
                if let Some(sn) = self.current_struct_name.as_deref() {
                    if sn == base
                        && self
                            .struct_method_ast_formal_param_types
                            .get(sn)
                            .and_then(|m| m.get(sig.name.rsplit("::").next().unwrap_or(&sig.name)))
                            .and_then(|formals| {
                                formals.get(pidx.saturating_sub(if sig.has_self_receiver {
                                    1
                                } else {
                                    0
                                }))
                            })
                            .is_some_and(|t| {
                                matches!(t, Type::Custom(_))
                                    && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                            })
                        {
                            return false;
                        }
                }
            }
        }
        would_be_ck
    }


    /// After IR coercion: ensure map/set key args borrow (`&key`), including when the
    /// resolved contract was a poisoned Owned `get` on a `MutexGuard` / map wrapper.
    /// Shared by MethodCall and Call(FieldAccess) (match scrutinees parse as the latter).
    pub(crate) fn finalize_post_ir_collection_key_arg(
        &self,
        coerced: &mut String,
        arg: &Expression<'ast>,
        arg_index: usize,
        method: &str,
        qualified_callee: &str,
        receiver_rt: Option<&str>,
        contract_sig: &crate::analyzer::FunctionSignature,
    ) {
        let key_receiver = crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
            qualified_callee,
            receiver_rt,
            contract_sig,
        );
        let mut key_sig = contract_sig.clone();
        let mut key_rt = key_receiver;
        let mut is_ck =
            self.is_collection_key_lookup_at_site(&key_sig, arg_index, key_rt.as_deref());
        // debug probe removed
        if !is_ck {
            if let Some(std_sig) =
                self.std_map_key_signature_for_wrapper(method, receiver_rt.or(key_rt.as_deref()))
            {
                if self.is_collection_key_lookup_at_site(&std_sig, arg_index, Some("HashMap")) {
                    key_sig = std_sig;
                    key_rt = Some("HashMap".into());
                    is_ck = true;
                }
            }
        }
        // P3.635: `self.inner.get(label)` when field typing fails to name `HashMap`
        // still must borrow Copy keys. Skip when the receiver is clearly not a map
        // (Vec/slice/user Store) or the formal is an owned Copy scalar (usize/i64) —
        // P3.649–651: `parts.get(0)` / `logs.remove(0)` / `store.get(99)`.
        if !is_ck && crate::codegen::rust::stdlib_method_traits::is_map_key_method(method) {
            let receiver_base = receiver_rt.map(|rt| rt.split('<').next().unwrap_or(rt));
            let receiver_is_non_map =
                receiver_base.is_some_and(|base| !self.is_std_map_like_receiver(base));
            let owned_copy_or_custom_get = receiver_rt.is_some_and(|rt| {
                let base = rt.split('<').next().unwrap_or(rt);
                if self.is_std_map_like_receiver(base) {
                    return false;
                }
                let key = format!("{base}::{method}");
                let sig = self.signature_registry.get_signature(&key).or_else(|| {
                    self.global_signature_registry
                        .as_ref()
                        .and_then(|g| g.get_signature(&key))
                });
                sig.is_some_and(|sig| {
                    let pidx = sig.arg_param_index(arg_index);
                    sig.formal_param_type(pidx)
                        .or_else(|| sig.param_types.get(pidx))
                        .is_some_and(|t| {
                            // P3.649–651: owned Copy indices / user Store keys skip map-key
                            // borrow. P3.660: WJ `string` / `String` keys must still borrow.
                            !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                                && !crate::codegen::rust::types::is_windjammer_text_type(t)
                                && !matches!(t, Type::String)
                                && (crate::type_classification::is_copy_pass_by_value_formal(t)
                                    || matches!(t, Type::Custom(_)))
                        })
                })
            }) || contract_sig
                .formal_param_type(contract_sig.arg_param_index(arg_index))
                .or_else(|| {
                    contract_sig
                        .param_types
                        .get(contract_sig.arg_param_index(arg_index))
                })
                .is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && crate::type_classification::is_copy_pass_by_value_formal(t)
                });
            if receiver_is_non_map || owned_copy_or_custom_get {
                // P3.649–651: peel stale `&0_usize` / `&99_i64` into owned Copy formals
                // when a prior pass treated `get`/`remove` as map-key sites.
                if coerced.starts_with('&') && !coerced.starts_with("&mut ") {
                    let pidx = contract_sig.arg_param_index(arg_index);
                    let owned_copy = contract_sig
                        .formal_param_type(pidx)
                        .or_else(|| contract_sig.param_types.get(pidx))
                        .is_some_and(|t| {
                            !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                                && crate::type_classification::is_copy_pass_by_value_formal(t)
                        })
                        || crate::codegen::rust::call_site_borrow::callee_user_arg_bare_formal_is_copy_pass_by_value(
                            contract_sig,
                            arg_index,
                        );
                    if owned_copy {
                        *coerced =
                            crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
                                .to_string();
                    }
                }
                return;
            }
            if let Some(std_sig) =
                SignatureRegistry::stdlib().get_signature(&format!("HashMap::{method}"))
            {
                key_sig = std_sig.clone();
                key_rt = Some("HashMap".into());
                is_ck = true;
            }
        }
        if !is_ck {
            return;
        }
        if coerced.ends_with(".to_string()")
            && !crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
                arg,
            )
        {
            *coerced = coerced.trim_end_matches(".to_string()").to_string();
        }
        // P3.658: demoted `&str` / emitted shared-ref formals are already `&Q` for
        // HashMap::get — emit-truth only (not inferred_borrowed on owned `String`).
        let (arg_already_rust_ref, arg_binding_already_shared_ref) = match arg {
            Expression::Identifier { name, .. } => {
                let emit_shared = self.emitted_rust_ref_formals.contains(name.as_str())
                    || self.str_ref_optimized_params.contains(name.as_str())
                    || self.caller_formal_emitted_shared_ref(name);
                (
                    emit_shared,
                    emit_shared || self.inferred_borrowed_params.contains(name.as_str()),
                )
            }
            Expression::Unary { op: crate::parser::UnaryOp::Ref, operand, .. } => { // `&0` / `&(q % 3)` borrow a value; `&"b"` is `&&str`
                let already = match &**operand { Expression::Identifier { .. } => !self.ref_operand_is_owned_local(operand), other => self.operand_rust_type_is_reference(other) };
                (already, already)
            }
            _ => (false, false),
        };
        // Peel only on emit-truth demoted refs (`key: &str`). Owned `String` +
        // inferred_borrowed must keep/restore `&key` (P3.576).
        if arg_already_rust_ref && coerced.starts_with('&') && !coerced.starts_with("&mut ") {
            *coerced =
                crate::codegen::rust::expression_utilities::borrow_base_expr(coerced).to_string();
        }
        crate::codegen::rust::call_site_borrow::finalize_collection_key_call_site_arg(
            Some(&key_sig),
            arg_index,
            arg,
            coerced,
            arg_already_rust_ref,
            key_rt.as_deref(),
            arg_binding_already_shared_ref,
        );
        // Belt: map-key sites need `&key` when finalize_collection_key early-returned
        // (stale Owned formals / String keys). Never re-borrow demoted `&str` (P3.658).
        // Owned `key: String` still needs this belt (P3.576).
        if arg_already_rust_ref {
            return;
        }
        if !coerced.starts_with('&') && !coerced.starts_with("&mut ") {
            crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(coerced);
        }
    }

    /// Signature-driven map/set key finalize: strip `&&` on already-shared bindings,
    /// then ensure `&K` when the formal is a collection-key lookup.
    ///
    /// Binding awareness lives here (IR) so method/free-call sites stay DRY.
    pub(super) fn finalize_ir_collection_key_arg(
        &self,
        arg_str: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
        receiver_type_name: Option<&str>,
    ) {
        let key_receiver = crate::codegen::rust::stdlib_method_traits::collection_key_receiver_type(
            callee_name,
            receiver_type_name,
            sig,
        );
        if !self.is_collection_key_lookup_at_site(sig, arg_index, key_receiver.as_deref()) {
            return;
        }

        if arg_str.ends_with(".to_string()")
            && matches!(
                arg_expr,
                Expression::Identifier { .. } | Expression::FieldAccess { .. }
            )
            && !crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
                arg_expr,
            )
        {
            *arg_str = arg_str.trim_end_matches(".to_string()").to_string();
        }

        let binding_name =
            crate::codegen::rust::call_site_borrow::borrow_target_identifier_name(arg_expr);
        let binding_already_shared = binding_name.as_ref().is_some_and(|name| {
            self.emitted_rust_ref_formals.contains(name)
                || self.str_ref_optimized_params.contains(name.as_str())
                || self.binding_emits_as_rust_shared_ref(name)
                || self.identifier_already_ref(name)
                || (self.inferred_borrowed_params.contains(name.as_str())
                    && !self.collection_key_owned_params.contains(name.as_str()))
        });
        let text_param_already_shared = binding_name.as_ref().is_some_and(|name| {
            !self.collection_key_owned_params.contains(name.as_str())
                && self.current_function_params.iter().any(|p| {
                    p.name == *name
                        && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                })
                && (self.emitted_rust_ref_formals.contains(name)
                    || self.str_ref_optimized_params.contains(name.as_str())
                    || self.inferred_borrowed_params.contains(name.as_str())
                    || self.identifier_already_ref(name))
        });
        let arg_already_rust_ref = binding_name.as_ref().is_some_and(|name| {
            self.identifier_already_ref(name)
                || self.emitted_rust_ref_formals.contains(name)
                || self.str_ref_optimized_params.contains(name.as_str())
                || self.inferred_borrowed_params.contains(name.as_str())
        });

        // Drop a spurious leading `&` when the binding already lowers as `&T` / `&str`
        // (HashMap::get(key) never HashMap::get(&key) → &&str).
        if binding_already_shared
            || text_param_already_shared
            || binding_name
                .as_ref()
                .is_some_and(|name| self.current_function_params.iter().any(|p| p.name == *name))
        {
            crate::codegen::rust::call_site_borrow::strip_redundant_borrow_on_ref_binding(
                arg_expr, arg_str,
            );
        }

        if binding_already_shared || text_param_already_shared {
            crate::codegen::rust::expression_utilities::strip_trailing_clone(arg_str);
            if arg_str.ends_with(".to_string().clone()") {
                let base = arg_str.trim_end_matches(".to_string().clone()");
                *arg_str = base.to_string();
            } else if arg_str.ends_with(".to_string()")
                && !crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
                    arg_expr,
                )
            {
                let base = arg_str.trim_end_matches(".to_string()");
                *arg_str = base.to_string();
            }
        }

        crate::codegen::rust::call_site_borrow::finalize_collection_key_call_site_arg(
            Some(sig),
            arg_index,
            arg_expr,
            arg_str,
            arg_already_rust_ref,
            key_receiver.as_deref(),
            binding_already_shared || text_param_already_shared,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::{FunctionSignature, OwnershipMode};
    use crate::CompilationTarget;

    fn generator_declaring(names: &[&str]) -> CodeGenerator<'static> {
        let mut g = CodeGenerator::new(SignatureRegistry::new(), CompilationTarget::Rust);
        for name in names {
            g.user_declared_struct_names.insert(name.to_string());
        }
        g
    }

    /// `method(self, key: Key)` as a user type declares it, or as multipass degrades the std lookup: an owned key.
    fn owned_key_signature(name: &str) -> FunctionSignature {
        FunctionSignature {
            name: name.to_string(),
            param_types: vec![
                Type::Custom("Self".to_string()),
                Type::Custom("Key".to_string()),
            ],
            param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
            has_self_receiver: true,
            ..Default::default()
        }
    }

    /// Is the key borrowed (`&K`) once the contract has been applied to an owned-key signature?
    fn key_is_borrowed(
        g: &CodeGenerator<'_>,
        sig_name: &str,
        qualified_name: &str,
        receiver_type: Option<&str>,
    ) -> bool {
        let mut sig = owned_key_signature(sig_name);
        g.restore_std_collection_key_contract(&mut sig, qualified_name, receiver_type);
        let by_ownership = sig.param_ownership[1] == OwnershipMode::Borrowed;
        let by_type = matches!(sig.param_types[1], Type::Reference(_));
        assert_eq!(by_ownership, by_type, "ownership and type agree: {sig:?}");
        by_ownership
    }

    #[test]
    fn a_std_lookup_gets_its_borrowed_key_back() {
        let g = generator_declaring(&[]);
        for (name, receiver) in [
            ("HashMap::get", "HashMap<Key, i32>"),
            ("BTreeMap::remove", "BTreeMap<Key, i32>"),
            ("HashSet::contains", "HashSet<Key>"),
        ] {
            assert!(key_is_borrowed(&g, name, name, Some(receiver)), "{name}");
            assert!(key_is_borrowed(&g, name, name, None), "{name}, no receiver");
        }
    }

    #[test]
    fn a_declared_type_named_like_a_collection_keeps_its_owned_key() {
        let g = generator_declaring(&["HashMap", "HashSet"]);
        for (name, receiver) in [
            ("HashMap::get", "HashMap"),
            ("HashMap::contains_key", "HashMap"),
            ("HashSet::contains", "HashSet"),
        ] {
            assert!(!key_is_borrowed(&g, name, name, Some(receiver)), "{name}");
            assert!(
                !key_is_borrowed(&g, name, name, None),
                "{name}, no receiver"
            );
        }
        let name = "BTreeMap::get";
        assert!(
            key_is_borrowed(&g, name, name, Some("BTreeMap<Key, i32>")),
            "declaring `HashMap` leaves `BTreeMap` a std map"
        );
    }

    #[test]
    fn a_bare_call_name_is_decided_by_the_signatures_own_receiver() {
        let std = generator_declaring(&[]);
        assert!(key_is_borrowed(&std, "HashMap::get", "get", None));
        let user = generator_declaring(&["HashMap"]);
        assert!(!key_is_borrowed(&user, "HashMap::get", "get", None));
    }

    #[test]
    fn a_std_path_is_the_std_map_in_a_file_that_declares_its_own_map() {
        let g = generator_declaring(&["HashMap"]);
        let std_map = Some("std::collections::HashMap<Key, i32>");
        assert!(key_is_borrowed(&g, "HashMap::get", "HashMap::get", std_map));
    }

    #[test]
    fn the_contract_itself_asks_whether_its_receiver_is_declared() {
        use crate::codegen::rust::signature_promotion::restore_stdlib_collection_key_contract;
        let key_after = |declared: &dyn Fn(&str) -> bool| {
            let mut sig = owned_key_signature("HashMap::get");
            restore_stdlib_collection_key_contract(&mut sig, Some("HashMap::get"), declared);
            sig.param_ownership[1]
        };
        assert_eq!(key_after(&|_| false), OwnershipMode::Borrowed);
        assert_eq!(key_after(&|o| o == "HashMap"), OwnershipMode::Owned);
    }
}
