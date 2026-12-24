//! Integer-width casts of call arguments to numeric formals after IR coercion.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Identifier / local already typed as `usize` — skip `as usize` / `_usize`.
    ///
    /// Do **not** treat `usize_variables` alone as emitted usize: loop-counter
    /// analysis marks `i` for comparisons (`while i < n`) while the Rust binding
    // may still be `i64`. Match [`identifier_emits_as_usize`].
    /// True when the expression still lowers as WJ `int` / i32 (not Rust `usize`).
    /// Loop-vs-`.len()` may list the binding in `usize_variables` while emit stays i64.
    fn expression_emits_as_wj_int_width(&self, expr: &Expression<'_>) -> bool {
        match expr {
            Expression::Identifier { name, .. } => self
                .current_function_params
                .iter()
                .find(|p| p.name == *name)
                .map(|p| &p.type_)
                .or_else(|| self.local_var_types.get(name.as_str()))
                .is_some_and(crate::codegen::rust::type_casting::type_is_wj_int_formal),
            Expression::Literal {
                value: Literal::Int(_),
                ..
            } => true,
            Expression::Binary {
                op: crate::parser::BinaryOp::Add
                    | crate::parser::BinaryOp::Sub
                    | crate::parser::BinaryOp::Mul
                    | crate::parser::BinaryOp::Div
                    | crate::parser::BinaryOp::Mod, left, right, ..
            } =>
            {
                self.expression_emits_as_wj_int_width(left)
                    || self.expression_emits_as_wj_int_width(right)
            }
            _ => self
                .infer_expression_type(expr)
                .as_ref()
                .is_some_and(crate::codegen::rust::type_casting::type_is_wj_int_formal),
        }
    }


    pub(crate) fn arg_expression_already_usize(&self, arg: &Expression<'ast>) -> bool {
        // Signature-driven usize formals must still wrap WJ `int` arith
        // (`i + j + 1` → `(i + j + 1) as usize`), not skip because `.len()`
        // comparison marked the Binary as usize.
        if self.expression_emits_as_wj_int_width(arg) {
            return false;
        }
        match arg {
            Expression::Identifier { name, .. } => self.identifier_emits_as_usize(name),
            _ => self.infer_expression_type_is_usize(arg) || self.expression_produces_usize(arg),
        }
    }


    /// Runtime/stdlib fallback declares `usize` at `pidx` while the WJ stub may still say `int`.
    fn fallback_signature_param_is_usize(
        &self,
        callee_name: &str,
        simple: &str,
        pidx: usize,
    ) -> bool {
        let is_usize_slot = |sig: &crate::analyzer::FunctionSignature| {
            sig.formal_param_type(pidx)
                .or_else(|| sig.param_types.get(pidx))
                .is_some_and(crate::codegen::rust::type_casting::type_is_usize)
        };
        // A function this file declares is its own contract: the bare key may hold another module's private
        // homonym (`cell(row, index: usize)` beside this file's `cell(cells, idx: int)`), which is not this callee.
        if self.own_file_definition(callee_name).is_some() {
            return false;
        }
        for reg in [
            self.global_signature_registry.as_deref(),
            Some(&self.signature_registry),
            Some(crate::analyzer::SignatureRegistry::stdlib()),
        ]
        .into_iter()
        .flatten()
        {
            for key in [callee_name, simple] {
                if reg
                    .get_fallback_signature(key)
                    .or_else(|| reg.get_signature(key))
                    .is_some_and(is_usize_slot)
                {
                    return true;
                }
            }
        }
        false
    }


    /// The signature for IR coercion of a bare free call (`f(..)`, no receiver): stdlib/runtime, global, file
    /// registry and the plain-call resolution; `same_function` keeps out a global homonym of another module.
    pub(super) fn bare_free_callee_ir_signature(
        &self,
        registry: &SignatureRegistry,
        lookup: &str,
        simple: &str,
        import_alias_resolved: bool,
        local_sig: Option<&crate::analyzer::FunctionSignature>,
        same_function: &dyn Fn(&crate::analyzer::FunctionSignature) -> bool,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let from_global = self
            .global_signature_registry
            .as_ref()
            .and_then(|g| g.get_signature(lookup).filter(|s| same_function(s)).cloned());
        let from_global_simple = if import_alias_resolved {
            None
        } else {
            self.global_signature_registry
                .as_ref()
                .and_then(|g| g.get_signature(simple).filter(|s| same_function(s)).cloned())
        };
        let from_reg = registry.get_signature(lookup).cloned();
        let from_local = local_sig.cloned();
        // Bare `contains` after `use std::strings` must still see the runtime
        // `&str` needle — not only the qualified `strings::contains` path.
        let runtime_mod =
            crate::codegen::rust::stdlib_method_traits::runtime_module_segment_from_callee_path(
                lookup,
            );
        
        
        let (from_stdlib_top, from_stdlib_fb) = if crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(lookup)
            || crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(runtime_mod)
        {
            let stdlib = SignatureRegistry::stdlib();
            (stdlib
                .get_signature(lookup)
                .or_else(|| stdlib.get_signature(&format!("{runtime_mod}::{simple}")))
                .cloned(), stdlib
                .get_fallback_signature(lookup)
                .or_else(|| stdlib.get_fallback_signature(&format!("{runtime_mod}::{simple}")))
                .cloned())
        } else {
            (None, None)
        };
        // Prefer defining-module / global refresh first so cross-module free calls
        // see `&str` (regression-049 `replay_to_lsn`) over stale local owned stubs.
        crate::codegen::rust::signature_promotion::pick_codegen_refreshed_signature([
            from_stdlib_top,
            from_stdlib_fb,
            from_global,
            from_global_simple,
            from_reg,
            from_local,
        ])
    }


    /// `usize` index/capacity and int→float casts from the resolved formal type.
    pub(super) fn apply_post_ir_numeric_formal_casts(
        &self,
        coerced: &mut String,
        arg_expr: &Expression<'ast>,
        callee_name: &str,
        arg_index: usize,
        sig: &crate::analyzer::FunctionSignature,
        receiver_type_name: Option<&str>,
        receiver: Option<&Expression<'ast>>,
    ) {
        if self.solver_typed_numeric_call(receiver, arg_expr) { return; }
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        // Prefer receiver-qualified formals so suffix-ambiguous methods (`insert` → Vec vs HashMap) never drive numeric casts from the wrong sig.
        let user_argc = sig.param_types.len().saturating_sub(usize::from(sig.has_self_receiver_slot()));
        let inferred_recv = receiver.and_then(|r| self.infer_expression_type(r));
        if self.integer_method_declared_by_core_surface(inferred_recv.as_ref(), simple) { return; }
        let mut cast_sig = receiver_type_name
            .and_then(|rt| {
                self.resolve_method_function_signature_specialized(
                    rt,
                    simple,
                    user_argc,
                    inferred_recv.as_ref(),
                )
            })
            .unwrap_or_else(|| self.bare_call_formals(callee_name, receiver_type_name, sig));
        // Stdlib generics stay `T`/`E` until specialized from the concrete receiver
        // (`Vec<usize>::push` → `usize`). Registry base names are unparameterized (`Vec`).
        if let Some(recv_ty) =
            crate::codegen::rust::stdlib_signature_specialization::receiver_type_from_name(
                receiver_type_name,
                inferred_recv.as_ref(),
            )
        {
            crate::codegen::rust::stdlib_signature_specialization::specialize_signature_for_receiver(
                &mut cast_sig,
                &recv_ty,
            );
        }
        let pidx = cast_sig.arg_param_index(arg_index);
        let formal = cast_sig
            .formal_param_type(pidx)
            .or_else(|| cast_sig.param_types.get(pidx));
        // Owns the fallback `usize` formal so `formal_for_usize` can borrow it;
        // assigned only in the branches that borrow it.
        let fallback_usize_formal: Option<Type>;
        let collection_elem_usize = inferred_recv
            .as_ref()
            .and_then(|rty| Self::peeled_collection_element_type(rty))
            .filter(|elem| crate::codegen::rust::type_casting::type_is_usize(elem))
            .cloned();
        let receiver_is_map = inferred_recv.as_ref().is_some_and(|rty| match rty {
            Type::Parameterized(name, _) | Type::Custom(name) => self.is_std_map_receiver(name),
            _ => false,
        }) || receiver_type_name.is_some_and(|n| self.is_std_map_receiver(n));
        let map_insert_key_slot = simple == "insert"
            && arg_index == 0
            && receiver_is_map
            && formal.is_some_and(|t| {
                matches!(t, Type::Generic(n) if n == "K" || n == "V")
                    || crate::codegen::rust::types::is_windjammer_text_type(t)
            });
        let formal_for_usize =
            if formal.is_some_and(crate::codegen::rust::type_casting::type_is_usize) {
                formal
            } else if formal.is_some_and(
                |t| matches!(t, Type::Custom(n) | Type::Generic(n) if n == "T" || n == "E"),
            ) && collection_elem_usize.is_some()
            {
                // Unspecialized store formal + concrete `Vec<usize>` / similar receiver.
                fallback_usize_formal = collection_elem_usize;
                fallback_usize_formal.as_ref()
            } else if formal.is_none_or(|t| {
                // Runtime fallback may declare `usize` while WJ stubs still say `int`.
                // Never override a concrete non-int formal (`drain(DenseCsr {..})`
                // must not become `(DenseCsr {..}) as usize` via a colliding fallback key).
                crate::codegen::rust::type_casting::type_is_wj_int_formal(t)
                    || matches!(
                        t,
                        Type::Custom(n) | Type::Generic(n)
                            if n == "T" || n == "E" || n == "K" || n == "V" || n == "int"
                    )
            }) && !map_insert_key_slot
                && self.fallback_signature_param_is_usize(callee_name, simple, pidx)
            {
                fallback_usize_formal = Some(Type::Custom("usize".to_string()));
                fallback_usize_formal.as_ref()
            } else if formal.is_some_and(crate::codegen::rust::type_casting::type_is_wj_int_formal)
                && !map_insert_key_slot
                && self.fallback_signature_param_is_usize(callee_name, simple, pidx)
            {
                fallback_usize_formal = Some(Type::Custom("usize".to_string()));
                fallback_usize_formal.as_ref()
            } else {
                formal
            };
        let already_usize = self.arg_expression_already_usize(arg_expr);
        let mut facts = self.arg_facts(arg_expr);
        crate::codegen::rust::type_casting::coerce_arg_str_for_usize_formal(
            Some(self),
            arg_expr,
            coerced,
            &mut facts,
            formal_for_usize,
            already_usize,
        );
        // runtime `process::exit(i32)` — cast WJ `int`/`i64` args.
        self.coerce_sized_int_arg(arg_expr, coerced, &mut facts, formal.or(formal_for_usize));
        // Numeric inference may have already emitted `1_usize` from a Vec::insert
        // suffix match; undo when the *effective* formal is not usize (after
        // specialization / collection-element recovery — not raw `T`).
        crate::codegen::rust::type_casting::strip_erroneous_usize_suffix_for_non_usize_formal(
            Some(self),
            arg_expr,
            coerced,
            &facts,
            formal_for_usize.or(formal),
        );

        let skip_cast = self.should_skip_int_to_float_auto_cast_with_global(
            receiver_type_name,
            simple,
            Some(callee_name),
        );
        if skip_cast {
            return;
        }
        // Integer receivers (`i32.max(-100).min(100)`) must not cast bounds to f32 when
        // only float `min`/`max` stubs exist in the registry.
        if receiver_type_name.is_some_and(crate::type_classification::is_integer_type)
            || inferred_recv
                .as_ref()
                .is_some_and(crate::codegen::rust::type_casting::type_is_wj_int_formal)
        {
            return;
        }
        let Some(param_ty) = cast_sig
            .param_type_for_arg(arg_index)
            .or_else(|| cast_sig.formal_param_type(pidx))
            .or_else(|| cast_sig.param_types.get(pidx))
        else {
            return;
        };
        let arg_ty = self.infer_expression_type(arg_expr);
        crate::codegen::rust::type_classification_utilities::maybe_cast_int_arg_to_float(
            coerced,
            arg_expr,
            param_ty,
            arg_ty.as_ref(),
        );
    }
}
