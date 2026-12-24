//! Ownership of the current function's parameters: solver first, analyzer where the solver is silent.

use super::{owned_type_to_ownership_mode, CodeGenerator};
use crate::analyzer::*;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// Select the IrFunction matching the current function being generated.
    /// Called at the start of each function's codegen.
    pub(crate) fn select_ir_function_for(&mut self, func_name: &str) {
        if self.ir_module_functions.is_empty() {
            self.current_ir_function = None;
            return;
        }
        let qualified = self
            .current_struct_name
            .as_ref()
            .map(|t| format!("{t}::{func_name}"))
            .unwrap_or_else(|| func_name.to_string());
        // Identity first: `Type::method` before a bare name (a same-named trait declaration is another function),
        // and the same module path (C3), so `b::take` never reads `a::take`'s IR.
        let fns = &self.ir_module_functions;
        let pick = |name: &str| {
            fns.iter()
                .filter(|f| f.name == name)
                .find(|f| f.module_path == self.current_module_path)
                .or_else(|| fns.iter().find(|f| f.name == name))
        };
        self.current_ir_function = pick(&qualified).or_else(|| pick(func_name)).cloned();
    }

    /// Get parameter ownership, preferring IR data when cutover is enabled.
    /// Falls back to `AnalyzedFunction.inferred_ownership` when IR data is unavailable
    /// or the ownership cutover flag is off.
    pub(crate) fn get_param_ownership(
        &self,
        param_name: &str,
        analyzed: &AnalyzedFunction<'_>,
    ) -> Option<OwnershipMode> {
        if self.ir_cutover.ownership {
            if let Some(ir_fn) = &self.current_ir_function {
                if let Some(safety_ty) = ir_fn.param_types.get(param_name) {
                    return Some(owned_type_to_ownership_mode(&safety_ty.ownership));
                }
            }
        }
        analyzed.inferred_ownership.get(param_name).copied()
    }

    /// Definitive IR param ownership (excludes `OwnedType::Inferred`).
    /// When present, formals must not re-walk the body for keep-owned heuristics.
    pub(crate) fn ir_param_ownership_definitive(&self, param_name: &str) -> Option<OwnershipMode> {
        if !self.ir_cutover.ownership {
            return None;
        }
        let ir_fn = self.current_ir_function.as_ref()?;
        let safety_ty = ir_fn.param_types.get(param_name)?;
        if matches!(
            safety_ty.ownership,
            crate::ir::safety_type::OwnedType::Inferred
        ) {
            return None;
        }
        Some(owned_type_to_ownership_mode(&safety_ty.ownership))
    }

    /// The solver itself moved `name` to Owned (the analyzer seed was not already Owned): an analyzer
    /// seed echoed back through the IR is not a solver decision.
    pub(crate) fn ir_param_owned_by_solver(&self, name: &str) -> bool {
        self.ir_param_ownership_definitive(name) == Some(OwnershipMode::Owned)
            && self.current_ir_function.as_ref().is_some_and(|f| {
                f.ownership_trail.get(name).is_some_and(|t| {
                    t.iter().any(|(stage, o)| {
                        *stage == "solver" && matches!(o, crate::ir::safety_type::OwnedType::Owned)
                    })
                })
            })
    }

    /// The analyzer found `name` read-only text AND the IR solver did not decide it is owned (a read-only
    /// looking parameter can still flow into an owned position through an alias or a branch value).
    /// Pub free-fn text formals are registry-seeded Owned before codegen (multipass ABI lock); that seed
    /// is not a solver decision unless the param flows as a value into a `let`.
    pub(crate) fn str_ref_optimizable_param(
        &self,
        analyzed: &AnalyzedFunction<'_>,
        name: &str,
    ) -> bool {
        analyzed.str_ref_optimizable_params.contains(name)
            && (!self.ir_param_owned_by_solver(name)
                || (analyzed.decl.is_pub
                    && analyzed.decl.parent_type.is_none()
                    && !crate::analyzer::Analyzer::param_is_branch_value_of_let(
                        name,
                        &analyzed.decl.body,
                    )))
    }

    /// Ownership for formal demotion / str_ref.
    ///
    /// Prefer definitive IR borrows (`Ref` / `MutRef`). Analyzer `Borrowed` /
    /// `MutBorrowed` still beats stale IR `Owned` (solver often leaves Owned
    /// before multipass convergence). Body-walk keep-owned must not override
    /// IR borrows — see `ir_param_ownership_definitive` at formal emit.
    pub(crate) fn param_ownership_for_formal_demotion(
        &self,
        param_name: &str,
        analyzed: &AnalyzedFunction<'_>,
    ) -> Option<OwnershipMode> {
        // ADR-0001: the IR solver is the owner. The analyzer is consulted only when no IR exists
        // (isolated unit tests / paths without an IR module), never to override the solver.
        self.ir_param_ownership_definitive(param_name)
            .or_else(|| analyzed.inferred_ownership.get(param_name).copied())
            .or_else(|| self.get_param_ownership(param_name, analyzed))
    }

    /// Record a hard error for a module-qualified call with no registry signature.
    pub(crate) fn report_missing_boundary_signature(&self, callee_name: &str) {
        let msg = format!("missing boundary signature for `{callee_name}`");
        let mut errors = self.boundary_signature_errors.borrow_mut();
        if !errors.iter().any(|e| e == &msg) {
            errors.push(msg);
        }
    }

    /// Module-qualified free-function path (not `Type::method` / `Self::method`).
    /// Same-crate `crate::mod::fn` paths are not external boundaries — signatures
    /// register under the bare function name within the crate multipass.
    pub(crate) fn is_module_boundary_callee(callee_name: &str) -> bool {
        let Some((qualifier, _)) = callee_name.rsplit_once("::") else {
            return false;
        };
        if qualifier == "Self" || qualifier.ends_with("::Self") {
            return false;
        }
        if qualifier == "crate" || qualifier.starts_with("crate::") {
            return false;
        }
        let last = qualifier.rsplit("::").next().unwrap_or(qualifier);
        last.chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && !crate::type_classification::is_primitive_type_name(last)
    }

    pub fn ir_cutover_call_sites_enabled(&self) -> bool {
        self.ir_cutover.call_sites
    }

    /// Check if a parameter name has ownership info (in IR or analyzer).
    pub(crate) fn has_param_ownership(
        &self,
        param_name: &str,
        analyzed: &AnalyzedFunction<'_>,
    ) -> bool {
        if self.ir_cutover.ownership {
            if let Some(ir_fn) = &self.current_ir_function {
                if ir_fn.param_types.contains_key(param_name) {
                    return true;
                }
            }
        }
        analyzed.inferred_ownership.contains_key(param_name)
    }

    pub(crate) fn infer_call_arg_actual_safety_type(
        &self,
        arg_expr: &Expression<'ast>,
        coerced: &str,
    ) -> crate::ir::safety_type::SafetyType {
        self.infer_actual_safety_type(arg_expr, coerced)
    }

    /// Get all param ownership entries, preferring IR when cutover is enabled.
    pub(crate) fn get_all_param_ownership(
        &self,
        analyzed: &AnalyzedFunction<'_>,
    ) -> Vec<(String, OwnershipMode)> {
        if self.ir_cutover.ownership {
            if let Some(ir_fn) = &self.current_ir_function {
                return ir_fn
                    .param_types
                    .iter()
                    .map(|(name, st)| (name.clone(), owned_type_to_ownership_mode(&st.ownership)))
                    .collect();
            }
        }
        analyzed
            .inferred_ownership
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    /// Get the effective inferred param type at a given index, preferring IR when cutover is enabled.
    ///
    /// When `param_types` cutover is on and IR has a resolved base type, emit from the
    /// analyzer's inferred parser Type that matches that IR binding (same source of truth
    /// as ownership cutover). Falls back to analyzer / declared type otherwise.
    pub(crate) fn get_effective_param_type<'b>(
        &self,
        param_idx: usize,
        param: &'b Parameter<'ast>,
        analyzed: &'b AnalyzedFunction<'ast>,
    ) -> &'b Type {
        let analyzer_ty = analyzed
            .inferred_param_types
            .get(param_idx)
            .unwrap_or(&param.type_);
        if !self.ir_cutover.param_types {
            return analyzer_ty;
        }
        let Some(ir_fn) = self.current_ir_function.as_ref() else {
            return analyzer_ty;
        };
        let Some(safety_ty) = ir_fn.param_types.get(&param.name) else {
            return analyzer_ty;
        };
        if safety_ty.base == crate::ir::safety_type::BaseType::Inferred {
            return analyzer_ty;
        }
        // IR resolved — analyzer inferred type is the parser projection of the same binding.
        analyzer_ty
    }
}
