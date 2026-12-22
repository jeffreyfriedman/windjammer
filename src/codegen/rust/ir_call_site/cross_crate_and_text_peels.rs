//! Redundant `.to_string()` peels and cross-crate dependency signatures for call arguments.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::{Expression, Type};

impl<'ast> CodeGenerator<'ast> {
    /// `.to_string()` is a no-op text coercion only when the source is already text.
    /// Numeric / non-text conversions (`self.rows.to_string()`) must stay so `push_str`
    /// can borrow `&i32.to_string()`, not `&i32`.
    pub(super) fn to_string_suffix_is_redundant_text_coercion(&self, arg_expr: &Expression<'_>) -> bool {
        let source = match arg_expr {
            Expression::MethodCall { object, .. } => *object,
            other => other,
        };
        if crate::codegen::rust::call_site_borrow::expression_is_string_literal(source) {
            return true;
        }
        self.infer_expression_type(source)
            .is_some_and(|t| crate::codegen::rust::types::is_windjammer_text_type(&t))
    }


    pub(super) fn peel_redundant_to_string_for_shared_ref(
        &self,
        arg_expr: &Expression<'_>,
        coerced: &mut String,
    ) {
        if crate::codegen::rust::string_utilities::is_genuine_non_literal_to_string_conversion(
            arg_expr,
        ) {
            return;
        }
        if coerced.ends_with(".to_string()")
            && self.to_string_suffix_is_redundant_text_coercion(arg_expr)
        {
            if let Some(stripped) = coerced.strip_suffix(".to_string()") {
                *coerced = stripped.to_string();
            }
        }
    }


    /// WJ `std/*.wj` stubs may still own-coerce literals after generate.
    // Stdlib/runtime `&str` is the source of truth (needle).
    pub(crate) fn peel_owned_literal_when_stdlib_expects_str_ref(
        &self,
        callee_name: &str,
        arg_index: usize,
        arg_expr: &Expression<'_>,
        coerced: &mut String,
    ) {
        if !crate::codegen::rust::call_site_borrow::expression_is_string_literal(arg_expr) {
            return;
        }
        let stdlib = SignatureRegistry::stdlib();
        let lookup = self.signature_lookup_callee_name(callee_name);
        let simple = lookup
            .rsplit("::")
            .next()
            .unwrap_or(lookup.as_ref())
            .to_string();
        let module =
            crate::codegen::rust::stdlib_method_traits::runtime_module_segment_from_callee_path(
                lookup.as_ref(),
            )
            .to_string();
        let qualified = if lookup.contains("::") {
            lookup.into_owned()
        } else if crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(&module) {
            format!("{module}::{simple}")
        } else {
            lookup.into_owned()
        };
        // Last-write `get_signature` is the boundary (`&str` needle). Fallback is
        // the raw runtime scan and must not win when it still owns the slot.
        let std_sig = stdlib
            .get_signature(&qualified)
            .or_else(|| stdlib.get_signature(callee_name))
            .or_else(|| stdlib.get_fallback_signature(&qualified))
            .or_else(|| stdlib.get_fallback_signature(callee_name))
            .or_else(|| {
                if crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(
                    &qualified,
                ) {
                    stdlib.get_signature(&format!("{module}::{simple}"))
                } else {
                    None
                }
            });
        if !crate::codegen::rust::stdlib_method_traits::runtime_or_str_ref_formal_skips_literal_owned(
            std_sig, arg_index,
        ) {
            return;
        }
        crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
            arg_expr, coerced,
        );
    }


    /// Defining-module / registry view: this argument slot emits owned Rust (not `&T`).
    pub(super) fn sig_arg_confirms_owned_emission(
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        let pidx = sig.arg_param_index(arg_index);
        // Demoted `&mut Vec` / `&mut T` is never owned emission — the Vec/map
        // shortcut must not override MutBorrowed (recursive `buf.clone()` into `&mut Vec`).
        if matches!(
            sig.param_ownership.get(pidx),
            Some(crate::analyzer::OwnershipMode::MutBorrowed)
        ) || sig
            .param_types
            .get(pidx)
            .is_some_and(|t| matches!(t, Type::MutableReference(_)))
            || sig
                .formal_param_type(pidx)
                .is_some_and(|t| matches!(t, Type::MutableReference(_)))
        {
            return false;
        }
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return true;
        }
        if sig.formal_param_type(pidx).is_some_and(|t| {
            !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                && crate::type_classification::is_copy_pass_by_value_formal(t)
        }) {
            return true;
        }
        // Bare WJ `Vec`/`Map` formals emit owned Rust containers (`contains(items)`
        // must not auto-borrow `&items` then leave E0308 into owned `Vec`).
        if crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(sig, pidx)
            && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
            && sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(pidx))
                .copied()
                != Some(true)
        {
            return true;
        }
        sig.formal_param_type(pidx)
            .or_else(|| sig.param_types.get(pidx))
            .is_some_and(|t| {
                // Converged `&T` / `&mut T` formals are never owned emission — stripping
                // the wrapper and testing bare Custom misclassified cross-crate MutBorrowed
                // metadata (`touch_grid(grid: &mut Grid)`) as owned (grid.clone()).
                if matches!(t, Type::Reference(_) | Type::MutableReference(_)) {
                    return false;
                }
                if crate::codegen::rust::types::is_windjammer_text_type(t) {
                    return !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                        sig, pidx,
                    );
                }
                // bare Custom in WJ AST is not owned emission when codegen demoted
                // to `&T` (`timeseries_ingest_batch_point_count(batch: &Batch)`).
                // Prefer `param_types` Reference wrap (sync from `conn: &Connection`) over
                // the WJ AST formal — otherwise reuse clones a non-Clone runtime type.
                if matches!(t, Type::Custom(_))
                    && sig
                        .param_types
                        .get(pidx)
                        .is_some_and(|pt| matches!(pt, Type::Reference(_)))
                {
                    return false;
                }
                matches!(t, Type::Custom(_))
                    && !crate::codegen::rust::stdlib_method_traits::is_map_type(t)
                    && !crate::codegen::rust::stdlib_method_traits::is_set_type(t)
                    && !crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
                    && sig
                        .emitted_rust_ref_params
                        .as_ref()
                        .and_then(|flags| flags.get(pidx))
                        .copied()
                        != Some(true)
            })
    }


    pub(in crate::codegen::rust) fn refreshed_call_site_sig_for_arg(
        &self,
        _registry: &SignatureRegistry,
        callee_name: &str,
        arg_index: usize,
        sig: &crate::analyzer::FunctionSignature,
    ) -> crate::analyzer::FunctionSignature {
        self.refresh_call_site_signature_for_arg(Some(sig.clone()), callee_name, arg_index)
            .unwrap_or_else(|| sig.clone())
    }


    /// Path-dep / import-alias metadata: this arg slot emits owned Rust (`String`), not `&str`.
    /// Used to peel IR over-borrow (`&value` into `require_nonempty(field: &str, value: String)`).
    ///
    /// Analyzer `Owned` on a bare WJ `string` is not enough — `parse_level` / `slugify`
    /// keep that flag after demoting the Rust formal to `&str`. Shared-ref emission
    /// (`emitted_rust_ref_params` / `callee_emits_shared_rust_ref_param`) wins
    /// **on the resolved callee**, not a stdlib homonym (`url::parse` vs local `parse`).
    pub(crate) fn cross_crate_dep_arg_confirms_owned(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        let (shared, owned) = self.cross_crate_dep_arg_emission(callee_name, arg_index);
        owned && !shared
    }


    /// Path-dep slot emits shared `&str` / `&T` (notes-api → `log_tagged` / `slugify`).
    pub(crate) fn cross_crate_dep_arg_confirms_shared(
        &self,
        callee_name: &str,
        arg_index: usize,
    ) -> bool {
        // Same-crate bare names (`touch`, `join`) are decided by local registry + IR.
        // Treating them as "dep shared" re-prefixes `&` onto already-`&T` formals (`run(csr: &DenseCsr) { touch(&csr) }`).
        if !self.callee_is_path_qualified_or_import_alias(callee_name) {
            return false;
        }
        self.cross_crate_dep_arg_emission(callee_name, arg_index).0
    }


    /// Path-dep / `use pkg::fn as alias` — not a same-crate bare identifier.
    pub(crate) fn callee_is_path_qualified_or_import_alias(&self, callee_name: &str) -> bool {
        let lookup = self.signature_lookup_callee_name(callee_name);
        lookup.contains("::") || self.is_import_alias_cross_crate_call(callee_name)
    }


    /// One callee signature: path-qualified / import-alias first, then same-crate
    /// exact local. Never OR every `parse`/`get` in the registry (Shared≠Lock).
    pub(crate) fn resolve_cross_crate_dep_signature(
        &self,
        callee_name: &str,
    ) -> Option<crate::analyzer::FunctionSignature> {
        let lookup = self.signature_lookup_callee_name(callee_name);
        let lookup_ref = lookup.as_ref();
        let simple = lookup_ref.rsplit("::").next().unwrap_or(lookup_ref);
        let path_qualified =
            lookup_ref.contains("::") || self.is_import_alias_cross_crate_call(callee_name);

        let from_reg =
            |reg: &crate::analyzer::SignatureRegistry, key: &str| reg.get_signature(key).cloned();

        if path_qualified {
            if let Some(s) = from_reg(&self.signature_registry, lookup_ref).or_else(|| {
                self.global_signature_registry
                    .as_ref()
                    .and_then(|g| from_reg(g, lookup_ref))
            }) {
                return Some(s);
            }
            if let Some(s) = self
                .global_signature_registry
                .as_ref()
                .and_then(|g| g.find_unique_signature_ending_with(simple).cloned())
                .or_else(|| {
                    self.signature_registry
                        .find_unique_signature_ending_with(simple)
                        .cloned()
                })
            {
                return Some(s);
            }
            if crate::codegen::rust::stdlib_method_traits::is_map_key_method(simple) {
                if let Some(s) = SignatureRegistry::stdlib()
                    .get_signature(&format!("HashMap::{simple}"))
                    .cloned()
                {
                    return Some(s);
                }
            }
            return None;
        }

        // Bare same-crate name (`parse`, `get`): local exact wins; a global `url::parse` never steals it, nor a method.
        let from_reg = |reg: &crate::analyzer::SignatureRegistry, key: &str| from_reg(reg, key).filter(|s| !s.has_self_receiver);
        if let Some(s) = from_reg(&self.signature_registry, callee_name)
            .or_else(|| from_reg(&self.signature_registry, lookup_ref))
            .or_else(|| from_reg(&self.signature_registry, simple))
        {
            return Some(s);
        }
        if let Some(g) = self.global_signature_registry.as_ref() {
            if let Some(s) = g.find_unique_signature_ending_with(simple).filter(|s| !s.has_self_receiver).cloned() {
                return Some(s);
            }
            if let Some(s) = from_reg(g, callee_name)
                .or_else(|| from_reg(g, lookup_ref))
                .or_else(|| from_reg(g, simple))
            {
                return Some(s);
            }
        }
        None
    }


    fn cross_crate_dep_arg_emission(&self, callee_name: &str, arg_index: usize) -> (bool, bool) {
        let Some(rs) = self.resolve_cross_crate_dep_signature(callee_name) else {
            return (false, false);
        };
        let pidx = rs.arg_param_index(arg_index);
        let shared = crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&rs, pidx)
            || rs
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|f| f.get(pidx))
                .copied()
                == Some(true);
        if shared {
            return (true, false);
        }
        let owned = Self::sig_arg_confirms_owned_emission(&rs, arg_index)
            || crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&rs, pidx);
        (false, owned)
    }
}
