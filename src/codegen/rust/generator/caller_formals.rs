//! How the current function's own formals and locals are emitted: owned, shared or mutable, and what callees extract from them.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when `name` was already passed to a field-extract callee earlier in this fn body.
    pub(in crate::codegen::rust) fn param_used_in_prior_field_extract_call(
        &self,
        name: &str,
    ) -> bool {
        if self.current_function_body.is_empty() {
            return false;
        }
        let limit = self.current_statement_idx;
        for (idx, stmt) in self.current_function_body.iter().enumerate() {
            if idx >= limit {
                break;
            }
            if self.statement_passes_param_to_field_extract_callee(stmt, name) {
                return true;
            }
        }
        false
    }

    fn statement_passes_param_to_field_extract_callee(
        &self,
        stmt: &crate::parser::Statement,
        param_name: &str,
    ) -> bool {
        use crate::parser::{Expression, Statement};
        let check_expr = |expr: &Expression| -> bool {
            match expr {
                Expression::Call {
                    function,
                    arguments,
                    ..
                } => {
                    let Some(callee_name) = (match &**function {
                        Expression::Identifier { name, .. } => Some(name.as_str()),
                        _ => None,
                    }) else {
                        return false;
                    };
                    for (i, (_label, arg)) in arguments.iter().enumerate() {
                        if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                            && self.callee_param_field_extracts_by_name(callee_name, i)
                        {
                            return true;
                        }
                    }
                    false
                }
                _ => false,
            }
        };
        match stmt {
            Statement::Let { value, .. } => check_expr(value),
            Statement::Expression { expr, .. } => check_expr(expr),
            Statement::Assignment { value, .. } => check_expr(value),
            _ => false,
        }
    }

    pub(in crate::codegen::rust) fn callee_param_field_extracts_by_name(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        let registry = match self.global_signature_registry.as_ref() {
            Some(g) => g,
            None => &self.signature_registry,
        };
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        let Some(sig) = registry
            .get_signature(callee_name)
            .or_else(|| registry.lookup_method(callee_name))
            .or_else(|| registry.find_unique_signature_ending_with(simple))
            .or_else(|| {
                self.signature_registry
                    .get_signature(callee_name)
                    .or_else(|| self.signature_registry.lookup_method(callee_name))
                    .or_else(|| {
                        self.signature_registry
                            .find_unique_signature_ending_with(simple)
                    })
            })
        else {
            return false;
        };
        let param_idx = sig.arg_param_index(arg_index);
        // Match `auto_clone::callee_arg_field_extracts`: field-extract demotes Move→Read
        // only for shared-ref formals. Owned WJ formals that match/project
        // (`value_tag(value: Value)`) still move — callers must `.clone()` on reuse (regression-063).
        let field_extract = sig
            .field_extract_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
            .unwrap_or(false);
        if !field_extract {
            return false;
        }
        match sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(param_idx))
            .copied()
        {
            Some(true) => return true,
            Some(false) => return false,
            None => {}
        }
        // Bare WJ source formals still move. Only explicit `&T` in `formal_param_types`
        // field-extracts as Read — never trust converged `param_types` Reference wraps.
        if !sig.formal_param_types.is_empty() {
            sig.formal_param_types
                .get(param_idx)
                .is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
        } else {
            false
        }
    }

    pub(crate) fn caller_keeps_owned_outer_formal(&self, param_name: &str) -> bool {
        self.current_function_params
            .iter()
            .any(|p| p.name == param_name && !self.emitted_rust_ref_formals.contains(param_name))
    }

    /// Owned non-Copy outer formals pass by move at call sites; Rust auto-borrows for `&T` callees.
    pub(crate) fn caller_owned_non_copy_formal(&self, name: &str) -> bool {
        self.current_function_params.iter().any(|p| {
            p.name == name
                && !self.emitted_rust_ref_formals.contains(name)
                && !self.caller_formal_emitted_shared_ref(name)
                && !self.is_type_copy(&p.type_)
                && !matches!(&p.type_, Type::Custom(n) if self.enum_is_unit_copy(n))
        })
    }

    /// True when the current function's emitted formal for `name` is shared `&T` / `&str`.
    /// Preregistered formal strings are authoritative after formal emit (HashSet can lag).
    pub(crate) fn caller_formal_emitted_shared_ref(&self, name: &str) -> bool {
        if self.emitted_rust_ref_formals.contains(name) {
            return true;
        }
        let Some(fn_name) = self.current_function_name.as_deref() else {
            return false;
        };
        let needle = format!("{name}: &");
        self.preregistered_free_function_emitted_params
            .get(fn_name)
            .into_iter()
            .flatten()
            .any(|formal| formal.contains(&needle) && !formal.contains(": &mut "))
    }

    /// Demoted `&T` outer formal (multipass readonly reuse) passed into an owned callee.
    ///
    /// Analyzer `inferred_borrowed_params` is not emit-truth: an owned formal
    /// (`col: CatalogColumnBinding`) can still be marked Borrowed while Rust
    /// emits by value. Last-use into `Vec::push` must move, not `.clone()`.
    pub(crate) fn caller_demoted_non_copy_formal_into_owned_callee(&self, name: &str) -> bool {
        if self.caller_keeps_owned_outer_formal(name) {
            return false;
        }
        (self.emitted_rust_ref_formals.contains(name)
            || self.inferred_borrowed_params.contains(name)
            || self.str_ref_optimized_params.contains(name)
            || self.current_fn_emitted_formal_is_shared_ref(name))
            && self
                .current_function_params
                .iter()
                .any(|p| p.name == name && !self.is_type_copy(&p.type_))
    }

    /// Local `let` bindings that hold owned non-Copy values (not outer formals).
    pub(crate) fn local_binding_is_owned_non_copy(&self, name: &str) -> bool {
        self.local_var_types.get(name).is_some_and(|t| {
            !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                && !self.is_type_copy(t)
                && !crate::type_classification::is_copy_pass_by_value_formal(t)
        })
    }

    /// Owned local into an owned WJ text formal must move (P3.590b `path`), even when
    /// stale registry metadata still marks the callee slot Borrowed / shared-ref.
    pub(in crate::codegen::rust) fn local_should_move_into_owned_text_formal(
        &self,
        binding: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let param_idx = sig.arg_param_index(arg_index);
        let binding_is_text = self.local_var_types.get(binding).is_some_and(|t| {
            let bare = match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            crate::codegen::rust::types::is_windjammer_text_type(bare)
        });
        let is_caller_formal = self
            .current_function_params
            .iter()
            .any(|p| p.name == binding);
        let ast_plain_text = self.current_struct_name.as_ref().is_some_and(|sn| {
            let simple = sig.name.rsplit("::").next().unwrap_or(sig.name.as_str());
            self.struct_method_ast_formal_param_types
                .get(sn.as_str())
                .and_then(|methods| methods.get(simple))
                .and_then(|formals| formals.get(arg_index))
                .is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && crate::codegen::rust::types::is_windjammer_text_type(t)
                })
        });
        let bare_wj_text_formal = ast_plain_text
            || crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string_for_call_arg(
                sig, arg_index,
            )
            || sig.formal_param_type(param_idx).is_some_and(|t| {
                !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                    && crate::codegen::rust::types::is_windjammer_text_type(t)
            });
        let callee_owned_text =
            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx)
                || (bare_wj_text_formal
                    && (!is_caller_formal
                        || !crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(
                            sig, param_idx,
                        )));
        if !callee_owned_text {
            return false;
        }
        if is_caller_formal {
            return self.caller_keeps_owned_outer_formal(binding);
        }
        if binding_is_text {
            return true;
        }
        true
    }

    /// Loop/match locals that are WJ text (possibly mis-tagged as `&string` in `local_var_types`).
    pub(in crate::codegen::rust) fn local_binding_is_windjammer_text(&self, binding: &str) -> bool {
        self.local_var_types.get(binding).is_some_and(|t| {
            let bare = match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            crate::codegen::rust::types::is_windjammer_text_type(bare)
        })
    }

    /// Signature-driven: callee arg emits owned in Rust (global registry refresh wins).
    pub(in crate::codegen::rust) fn callee_arg_emits_owned_contract(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        self.ir_callee_arg_emits_owned_contract(
            &self.signature_registry,
            callee_name,
            arg_index,
            None,
            None,
        ) || self.global_signature_registry.as_ref().is_some_and(|g| {
            self.ir_callee_arg_emits_owned_contract(g, callee_name, arg_index, None, None)
        })
    }

    pub(in crate::codegen::rust) fn caller_emits_mut_ref_formal(&self, param_name: &str) -> bool {
        self.emitted_rust_ref_formals.contains(param_name)
            && self
                .current_function_params
                .iter()
                .any(|p| p.name == param_name)
            && !self.str_ref_optimized_params.contains(param_name)
            && !self
                .current_function_params
                .iter()
                .find(|p| p.name == param_name)
                .is_some_and(|p| crate::codegen::rust::types::is_windjammer_text_type(&p.type_))
    }

    pub(in crate::codegen::rust) fn callee_slot_emits_mut_borrow(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
        for key in [callee_name, simple] {
            if let Some(sig) = self.signature_registry.get_signature(key).or_else(|| {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| g.get_signature(key))
            }) {
                let pidx = sig.arg_param_index(arg_index);
                if matches!(
                    sig.param_ownership.get(pidx),
                    Some(crate::analyzer::OwnershipMode::MutBorrowed)
                ) || sig
                    .param_types
                    .get(pidx)
                    .is_some_and(|t| matches!(t, crate::parser::Type::MutableReference(_)))
                {
                    return true;
                }
            }
        }
        false
    }
}
