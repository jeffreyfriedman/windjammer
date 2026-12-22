//! Bindings and arguments whose type is `Copy`, which pass by value.

use super::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    /// True when the named caller formal is a Copy pass-by-value type (`f32`, `i32`, …).
    pub(crate) fn caller_param_is_copy_pass_by_value(&self, name: &str) -> bool {
        self.current_function_params.iter().any(|p| {
            p.name == name && crate::type_classification::is_copy_pass_by_value_formal(&p.type_)
        })
    }

    /// Copy payload from a `match` / `if let` pattern (enum tuple field, etc.).
    pub(crate) fn copy_match_payload_binding(&self, name: &str) -> bool {
        self.match_arm_bindings.contains(name) && self.binding_name_is_copy(name)
    }

    /// Owned Copy match payloads pass by value at call sites — emit bare `qty`, not `*qty`.
    pub(crate) fn normalize_owned_copy_match_binding_call_arg(
        &self,
        arg_expr: &Expression<'ast>,
        coerced: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> String {
        let Expression::Identifier { name, .. } = arg_expr else {
            return coerced.to_string();
        };
        if !self.copy_match_payload_binding(name) {
            return coerced.to_string();
        }
        let pidx = sig.arg_param_index(arg_index);
        if crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, pidx) {
            return coerced.to_string();
        }
        // Enum/`match` Copy payloads are owned bindings — pass by value (`qty`), not `*qty`.
        name.to_string()
    }

    /// HashSet/HashMap loop elements are `&T` — deref when callee expects owned Copy scalar.
    ///
    /// Never emit `*binding.clone()`: `&Copy::clone` autoderefs to owned Copy, so a leading
    /// `*` would deref the owned value (E0614). Strip redundant `.clone()` then emit `*binding`.
    pub(crate) fn normalize_borrowed_iter_elem_for_owned_copy_scalar(
        &self,
        arg_expr: &Expression<'ast>,
        coerced: &str,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> String {
        let Expression::Identifier { name, .. } = arg_expr else {
            return coerced.to_string();
        };
        if !self.borrowed_iterator_vars.contains(name) {
            return coerced.to_string();
        }
        let pidx = sig.arg_param_index(arg_index);
        if crate::ir::signature_bridge::call_site_expects_shared_borrow(sig, pidx) {
            return coerced.to_string();
        }
        let wants_owned_copy_scalar = sig
            .formal_param_type(pidx)
            .or_else(|| sig.param_types.get(pidx))
            .is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                crate::type_classification::is_copy_pass_by_value_formal(bare)
            });
        if !wants_owned_copy_scalar {
            return coerced.to_string();
        }
        let mut base = coerced.to_string();
        crate::codegen::rust::expression_utilities::strip_trailing_clone(&mut base);
        if let Some(rest) = base.strip_prefix("&mut ") {
            base = rest.to_string();
        } else if let Some(rest) = base.strip_prefix('&') {
            base = rest.to_string();
        }
        if base.starts_with('*') {
            return base;
        }
        format!("*{base}")
    }

    /// Whether a binding (param, local, or implicit struct field) is Copy.
    pub(crate) fn binding_name_is_copy(&self, name: &str) -> bool {
        if self
            .current_function_params
            .iter()
            .find(|p| p.name == name)
            .is_some_and(|p| self.is_type_copy(&p.type_))
        {
            return true;
        }
        if self.local_var_types.get(name).is_some_and(|t| {
            // `&Note` is Copy as a reference. The binding is Copy only when the
            // pointee is Copy — otherwise owned formals must clone (P3.725).
            // Peel every ref layer: `&&Vec` is not Copy just because `&T` is.
            let mut cur = t;
            while let Type::Reference(inner) | Type::MutableReference(inner) = cur {
                cur = inner.as_ref();
            }
            self.is_type_copy(cur)
        }) {
            return true;
        }
        if self.in_impl_block && self.current_struct_fields.contains(name) {
            if let Some(struct_name) = &self.current_struct_name {
                if let Some(fields) = self.lookup_struct_field_types(struct_name) {
                    if let Some(field_ty) = fields.get(name) {
                        return self.is_type_copy(field_ty);
                    }
                }
            }
        }
        false
    }

    /// Whether an expression's inferred type is Copy (including through references).
    pub(crate) fn expression_is_copy(&self, expr: &Expression<'ast>) -> bool {
        self.infer_expression_type(expr).is_some_and(|t| {
            let pointee = match &t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            self.is_type_copy(pointee)
        })
    }

    /// True when `arg_str` is a numeric/`bool` cast whose result is always Copy.
    pub(crate) fn arg_str_is_copy_scalar_numeric_cast(arg_str: &str) -> bool {
        crate::codegen::rust::expression_utilities::is_copy_scalar_numeric_cast(arg_str)
    }

    /// True when this call argument is a Copy value (scalar *or* aggregate).
    /// Registry/`is_type_copy` is the source of truth — never clone Copy types.
    pub(crate) fn call_arg_is_copy_identity(
        &self,
        arg_expr: &Expression<'ast>,
        formal: Option<&Type>,
    ) -> bool {
        if formal.is_some_and(|t| {
            let bare = match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            // Unsubstituted stdlib params (`Vec::push` formal `T`) are not Copy.
            // A poisoned `copy_types` entry for `T` must not erase Clone of `&Note`.
            if let Type::Custom(name) = bare {
                if self.lookup_struct_field_types(name).is_none()
                    && !crate::type_classification::is_copy_primitive(name)
                    && !self.enum_is_unit_copy(name)
                {
                    return false;
                }
            }
            self.is_type_copy(bare)
        }) {
            return true;
        }
        if let Some(ty) = self.infer_expression_type(arg_expr) {
            let bare = match &ty {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            if self.is_type_copy(bare) {
                return true;
            }
        }
        if let Expression::Identifier { name, .. } = arg_expr {
            if self.binding_name_is_copy(name) || self.copy_match_payload_binding(name) {
                return true;
            }
            // unit-enum formals may miss registry during early call emit;
            // empty-payload enums in the variant registry are still Copy.
            if self.current_function_params.iter().any(|p| p.name == *name) {
                if let Some(Type::Custom(ty_name)) = self
                    .current_function_params
                    .iter()
                    .find(|p| p.name == *name)
                    .map(|p| &p.type_)
                {
                    if self.enum_is_unit_copy(ty_name) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True when `name` is a known unit-only (hence Copy) enum.
    ///
    /// Accepts bare enum names (`WeatherType`) or variant paths (`WeatherType::Clear`).
    pub(crate) fn enum_is_unit_copy(&self, name: &str) -> bool {
        let enum_name = if crate::type_classification::is_enum_variant_constructor_path(name) {
            name.rsplit_once("::").map(|(e, _)| e).unwrap_or(name)
        } else {
            name
        };
        let base = enum_name.rsplit("::").next().unwrap_or(enum_name);
        if self.copy_types_registry.contains(name)
            || self.copy_types_registry.contains(enum_name)
            || self.copy_types_registry.contains(base)
        {
            return true;
        }
        // Key form is `Enum::Variant` — all payloads empty ⇒ unit-only Copy enum.
        self.enum_variant_types
            .unit_only(name, enum_name, base)
            .unwrap_or(false)
    }

    /// True when `name` is a scalar Copy pass-by-value binding (`i64`, `bool`, …),
    /// not a Copy aggregate/enum that still moves at the Rust ABI.
    pub(crate) fn binding_is_copy_pass_by_value_scalar(&self, name: &str) -> bool {
        if crate::type_classification::copy_primitive_associated_path_type(name).is_some() {
            return true;
        }
        if let Some(p) = self.current_function_params.iter().find(|p| p.name == name) {
            return crate::type_classification::is_copy_pass_by_value_formal(&p.type_);
        }
        if let Some(t) = self.local_var_types.get(name) {
            let bare = match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            return crate::type_classification::is_copy_pass_by_value_formal(bare);
        }
        if let Some(t) = self.module_const_type_for_binding(name) {
            return crate::type_classification::is_copy_pass_by_value_formal(t);
        }
        false
    }

    /// True when binding `name` is a Copy type (scalar or aggregate/newtype).
    // auto-clone must not emit `id.clone()` for Copy `LightId` /
    /// `ComponentId` into owned slots — Rust copies implicitly.
    pub(crate) fn binding_is_copy_type(&self, name: &str) -> bool {
        if self.binding_is_copy_pass_by_value_scalar(name) {
            return true;
        }
        if let Some(p) = self.current_function_params.iter().find(|p| p.name == name) {
            return self.is_type_copy(&p.type_);
        }
        if let Some(t) = self.local_var_types.get(name) {
            let bare = match t {
                Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                other => other,
            };
            return self.is_type_copy(bare);
        }
        false
    }

    /// Resolve `CONST` or `module::CONST` against library-wide `module_const_types` (P3.280).
    pub(crate) fn module_const_type_for_binding(&self, name: &str) -> Option<&Type> {
        if let Some(t) = self.module_const_types.get(name) {
            return Some(t);
        }
        name.rsplit("::")
            .next()
            .filter(|leaf| *leaf != name)
            .and_then(|leaf| self.module_const_types.get(leaf))
    }
}
