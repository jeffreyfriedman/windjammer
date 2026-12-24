//! `usize` detection and inferred-type reference-structure checks.

use crate::codegen::rust::CodeGenerator;
use crate::ir::safety_type::BaseType;
use crate::parser::{BinaryOp, Expression, Literal, Type};

impl<'ast> CodeGenerator<'ast> {
    /// Check if an expression's inferred type wraps a reference
    /// (e.g. `Option<&T>`, `Result<&T, E>`).
    pub(in crate::codegen::rust) fn expression_type_contains_reference(
        &self,
        expr: &Expression,
    ) -> bool {
        self.infer_expression_type(expr)
            .as_ref()
            .is_some_and(Self::type_contains_reference_static)
    }

    pub(in crate::codegen::rust) fn type_contains_reference_static(ty: &Type) -> bool {
        match ty {
            Type::Reference(_) | Type::MutableReference(_) => true,
            Type::Option(inner) => Self::type_contains_reference_static(inner),
            Type::Result(ok, _) => Self::type_contains_reference_static(ok),
            _ => false,
        }
    }

    pub(in crate::codegen::rust) fn type_contains_mut_reference_static(ty: &Type) -> bool {
        match ty {
            Type::MutableReference(_) => true,
            Type::Option(inner) => Self::type_contains_mut_reference_static(inner),
            Type::Result(ok, _) => Self::type_contains_mut_reference_static(ok),
            _ => false,
        }
    }

    /// Check if an expression already produces `&str`, making a redundant
    /// `.as_str()` call unnecessary. Uses type inference plus borrowed-param tracking.
    pub(in crate::codegen::rust) fn expression_produces_str_ref(&self, expr: &Expression) -> bool {
        if let Some(ty) = self.infer_expression_type(expr) {
            if matches!(
                ty,
                Type::Reference(ref inner) if matches!(inner.as_ref(), Type::String)
            ) {
                return true;
            }
        }
        if let Expression::Identifier { name, .. } = expr {
            if self.inferred_borrowed_params.contains(name.as_str()) {
                if let Some(param) = self
                    .current_function_params
                    .iter()
                    .find(|p| p.name == *name)
                {
                    if matches!(&param.type_, Type::String) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Check if an expression produces usize (e.g., .len(), array indexing)
    /// Used for auto-casting between i32 and usize in comparisons
    pub(crate) fn expression_produces_usize(&self, expr: &Expression) -> bool {
        match expr {
            Expression::MethodCall { object, method, .. } => {
                let obj_ty = self.infer_expression_type(object);
                let recv = obj_ty.as_ref().and_then(Self::type_to_name);
                if crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                    method,
                    recv.as_deref(),
                    &self.signature_registry,
                ) {
                    return true;
                }
                // `&str` / unknown receivers: consensus or String::{method} usize API.
                if self.method_call_rust_emits_usize(expr) {
                    return true;
                }
                if self.infer_expression_type_is_usize(expr) {
                    return true;
                }
                false
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                // `strings.len(s)` / `json.len(v)` parse as Call(FieldAccess) with args —
                // registry baseline returns Rust `usize` even when WJ stubs say `-> int`.
                if self.method_call_rust_emits_usize(expr) {
                    return true;
                }
                if arguments.is_empty() {
                    if let Expression::FieldAccess { object, field, .. } = function {
                        if crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                            field,
                            self.infer_expression_type(object)
                                .as_ref()
                                .and_then(Self::type_to_name)
                                .as_deref(),
                            &self.signature_registry,
                        ) {
                            return true;
                        }
                    }
                }
                // Free calls — inferred/registry return type.
                self.infer_expression_type_is_usize(expr)
            }
            // Binary ops with usize operands: i + 1, len() - 1, etc.
            // TDD FIX (Bug #4): If BOTH sides are usize (or one side is usize and other is int literal),
            // then the result is usize. The old logic used OR which was wrong.
            Expression::Binary {
                op,
                left,
                right,
                location: _,
            } => {
                match op {
                    // Arithmetic operations preserve usize if both operands are usize-compatible
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Mod => {
                        let left_is_usize = self.expression_produces_usize(left);
                        let right_is_usize = self.expression_produces_usize(right);

                        // Int literals adapt to the other operand's type
                        let right_is_literal = matches!(**right, Expression::Literal { .. });
                        let left_is_literal = matches!(**left, Expression::Literal { .. });

                        // Result is usize if:
                        // - Both are usize, OR
                        // - One is usize and the other is an int literal
                        (left_is_usize && (right_is_usize || right_is_literal))
                            || (right_is_usize && left_is_literal)
                    }
                    // Comparison/logical operations don't produce usize
                    _ => false,
                }
            }
            // Casts to usize: (x as usize)
            Expression::Cast { type_, .. } => {
                matches!(type_, Type::Custom(name) if name == "usize")
            }
            // Variables assigned from .len() or typed as usize
            Expression::Identifier { name, .. } => {
                // P3.516: WJ `int` / i64 bindings stay i64 even if a while-prepass
                // stuffed them into `usize_variables` (`let mut k = ti; while k <= texts.len()`).
                // The old usize-first check made the later "binding width beats usize"
                // branch unreachable and left `k <= texts.len()` uncast (E0308).
                if self.identifier_is_wj_int_i64_binding(name) {
                    return false;
                }
                // P3.373: `let v2 = i2 * 3` (usize) in i32-param files may still have return-width
                // `Int32` on `local_var_types` — trust `usize_variables` unless this is an explicit
                // i32 loop counter (P3.335 / P3.299).
                if self.usize_variables.contains(name)
                    && !self.codegen_i32_binding_names.contains(name)
                    && !self.literal_init_wj_int_loop_counters.contains(name)
                {
                    return true;
                }
                // Binding width beats `.len()`-compare promotion into `usize_variables`
                // (`let mut i = 0` under `-> int` stays i64; cast `strings::len` instead — P3.299).
                if self.local_var_types.get(name.as_str()).is_some_and(|t| {
                    matches!(t, Type::Int | Type::Int32)
                        || matches!(
                            t,
                            Type::Custom(n)
                                if matches!(n.as_str(), "int" | "i64" | "i32" | "u32" | "u64")
                        )
                }) {
                    return false;
                }
                if self.usize_variables.contains(name) {
                    // P3.679: let-emit recorded this counter as i32. A later index
                    // formal must not make `while i < 64` suffix the bound `64_usize`.
                    if self.codegen_i32_binding_names.contains(name) {
                        return false;
                    }
                    return true;
                }

                // Check if this is a struct field with usize type (in impl block)
                if self.in_impl_block && self.current_struct_fields.contains(name) {
                    // Look up the struct to see if this field is usize
                    // Strip generic parameters: "Pool<T>" → "Pool"
                    if let Some(struct_name) = &self.current_struct_name {
                        let base_name = struct_name.split('<').next().unwrap_or(struct_name);
                        if let Some(usize_fields) = self.usize_struct_fields.get(base_name) {
                            if usize_fields.contains(name) {
                                return true;
                            }
                        }
                    }
                }

                // Fallback: check parameters and local variable types via type inference
                self.infer_expression_type_is_usize(expr)
            }
            // Field access: self.field_name or obj.field_name (including nested)
            Expression::FieldAccess { object, field, .. } => {
                // Numeric tuple index: only usize when that element is usize (not `(u64, bool).0`).
                if field.chars().all(|c| c.is_ascii_digit()) {
                    return self.infer_expression_type_is_usize(expr);
                }
                // Check if accessing a usize field on self (fast path)
                if let Expression::Identifier { name: obj_name, .. } = &**object {
                    if obj_name == "self" && self.in_impl_block {
                        // Look up struct to see if this field is usize
                        if let Some(struct_name) = &self.current_struct_name {
                            // Strip generic parameters: "Pool<T>" → "Pool"
                            let base_name = struct_name.split('<').next().unwrap_or(struct_name);
                            if let Some(usize_fields) = self.usize_struct_fields.get(base_name) {
                                if usize_fields.contains(field) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                // Fallback: use type inference for obj.field, self.config.field, etc.
                self.infer_expression_type_is_usize(expr)
            }
            _ => false,
        }
    }

    /// Check if an expression's inferred type is usize.
    /// Uses infer_expression_type() for comprehensive type resolution including
    /// parameters, local variables, nested field access, and method return types.
    pub(in crate::codegen::rust) fn infer_expression_type_is_usize(
        &self,
        expr: &Expression,
    ) -> bool {
        if let Some(t) = self.infer_expression_type(expr) {
            return matches!(t, Type::Custom(ref name) if name == "usize");
        }
        false
    }

    /// `true` when comparing against `.len()` should cast the **usize/len** side to `i64`
    /// (Windjammer `int` / signed Rust integers on the other operand).
    ///
    /// When the other operand is already `usize` (or an untyped int literal, which Rust
    /// matches to `usize` next to `.len()`), returns `false`.
    pub(in crate::codegen::rust) fn comparison_other_side_needs_len_as_i64(
        &self,
        expr: &Expression,
    ) -> bool {
        if let Expression::Identifier { name, .. } = expr {
            if self.codegen_i32_binding_names.contains(name)
                || self.local_var_types.get(name.as_str()).is_some_and(|t| {
                    matches!(t, Type::Int32) || matches!(t, Type::Custom(n) if n == "i32")
                })
            {
                return false;
            }
            if self.local_var_types.get(name.as_str()).is_some_and(|t| {
                matches!(t, Type::Int)
                    || matches!(
                        t,
                        Type::Custom(n)
                            if matches!(n.as_str(), "int" | "i64" | "u32" | "u64")
                    )
            }) {
                return true;
            }
            if self.usize_variables.contains(name) {
                return false;
            }
        }
        // P3.568: `i + marker_len <= n` — recurse before usize early-outs. Mixed
        // i64+usize arithmetic is often inferred as usize, which previously skipped
        // the cast and left the `strings.len` binding bare (E0308).
        if let Expression::Binary {
            op, left, right, ..
        } = expr
        {
            if matches!(
                op,
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
            ) && (self.comparison_other_side_needs_len_as_i64(left)
                || self.comparison_other_side_needs_len_as_i64(right))
            {
                return true;
            }
        }
        if self.infer_expression_type_is_usize(expr) {
            return false;
        }
        if self.expression_produces_usize(expr) {
            return false;
        }
        // Untyped integer: Rust infers `usize` next to `.len()` — never force `len() as i64`.
        if matches!(
            expr,
            Expression::Literal {
                value: Literal::Int(_),
                ..
            }
        ) {
            return false;
        }
        if let Some(t) = self.infer_expression_type(expr) {
            if Self::unsigned_int_width_for_len_cast(&t).is_some() {
                return false;
            }
            if Self::type_is_signed_int_for_len_usize_comparison(&t) {
                return true;
            }
        }
        if self.numeric_inference.is_some() {
            use crate::type_inference::IntType;
            let it = self.int_type_for_mixed_int_codegen(expr);
            if it == IntType::Usize {
                return false;
            }
            if matches!(it, IntType::I32 | IntType::U32 | IntType::Usize) {
                return false;
            }
            return matches!(
                it,
                IntType::I8 | IntType::I16 | IntType::I64 | IntType::Isize
            );
        }
        false
    }

    fn type_is_signed_int_for_len_usize_comparison(t: &Type) -> bool {
        match t {
            Type::Int32 => false,
            Type::Int => true,
            Type::Custom(name) => {
                if name == "i32" {
                    return false;
                }
                crate::type_classification::is_integer_type(name) && name.starts_with('i')
            }
            Type::Reference(inner) | Type::MutableReference(inner) => {
                Self::type_is_signed_int_for_len_usize_comparison(inner)
            }
            _ => false,
        }
    }

    /// When comparing `u64` (etc.) against `.len()`, cast the **len** side to that width — not `i64`.
    pub(in crate::codegen::rust) fn unsigned_int_width_for_len_cast(
        ty: &Type,
    ) -> Option<&'static str> {
        match ty {
            Type::Uint => Some("u32"),
            Type::Custom(name) => match name.as_str() {
                "u8" => Some("u8"),
                "u16" => Some("u16"),
                "u32" => Some("u32"),
                "u64" => Some("u64"),
                "u128" => Some("u128"),
                _ => None,
            },
            Type::Reference(inner) | Type::MutableReference(inner) => {
                Self::unsigned_int_width_for_len_cast(inner.as_ref())
            }
            _ => None,
        }
    }

    /// i32 counters vs `.len()`: cast len to `i32`, not `i64` (P3.338).
    pub(in crate::codegen::rust) fn narrow_signed_width_for_len_compare(
        ty: &Type,
    ) -> Option<&'static str> {
        match ty {
            Type::Int32 => Some("i32"),
            Type::Custom(name) if name == "i32" => Some("i32"),
            Type::Reference(inner) | Type::MutableReference(inner) => {
                Self::narrow_signed_width_for_len_compare(inner.as_ref())
            }
            _ => None,
        }
    }

    pub(in crate::codegen::rust) fn expression_narrow_signed_width_for_len_compare(
        &self,
        expr: &Expression,
    ) -> Option<&'static str> {
        if let Expression::Identifier { name, .. } = expr {
            if self.codegen_i32_binding_names.contains(name) {
                return Some("i32");
            }
            if let Some(t) = self.local_var_types.get(name) {
                if let Some(w) = Self::narrow_signed_width_for_len_compare(t) {
                    return Some(w);
                }
            }
        }
        self.infer_expression_type(expr)
            .as_ref()
            .and_then(Self::narrow_signed_width_for_len_compare)
            .or_else(|| {
                if self.int_type_for_mixed_int_codegen(expr) == crate::type_inference::IntType::I32
                {
                    Some("i32")
                } else {
                    None
                }
            })
    }

    pub(in crate::codegen::rust) fn expression_unsigned_width_for_len_cast(
        &self,
        expr: &Expression,
    ) -> Option<&'static str> {
        self.infer_expression_type(expr)
            .as_ref()
            .and_then(Self::unsigned_int_width_for_len_cast)
            .or_else(|| {
                if let Expression::Identifier { name, .. } = expr {
                    self.local_var_types
                        .get(name)
                        .and_then(Self::unsigned_int_width_for_len_cast)
                } else {
                    None
                }
            })
    }

    /// Name of a declared integer type as `maybe_cast_usize_to_int_target` expects it. The set of
    /// widths is the conversion table's (`int_conversion_table`), not a site-local list.
    pub(in crate::codegen::rust) fn declared_int_target_name(t: &Type) -> Option<&'static str> {
        use crate::type_inference::int_conversion_table::IntWidth;
        let name = match t {
            Type::Int => "int",
            Type::Int32 => "i32",
            Type::Uint => "u32",
            Type::Custom(n) => n.as_str(),
            _ => return None,
        };
        if name == "int" {
            return Some("int");
        }
        IntWidth::from_name(name).map(IntWidth::rust_name)
    }

    /// A 128-bit declared width in force for the literal being emitted (annotated binding, assignment
    /// target, declared parameter or struct field), from the conversion table's width set.
    pub(in crate::codegen::rust) fn declared_wide_literal_width(
        &self,
    ) -> Option<crate::type_inference::int_conversion_table::IntWidth> {
        let ctx = self
            .assignment_int_target_type
            .as_ref()
            .or(self.call_arg_expected_type.as_ref())
            .or_else(|| {
                let (s, f) = (
                    self.current_struct_literal_name.as_ref()?,
                    self.current_struct_field_name.as_ref()?,
                );
                self.in_struct_literal_field
                    .then(|| self.lookup_struct_field_types(s).and_then(|m| m.get(f)))
                    .flatten()
            })?;
        let name = Self::declared_int_target_name(Self::peel_option_result_payload(ctx))?;
        crate::type_inference::int_conversion_table::IntWidth::from_name(name).filter(|w| w.bits() == 128)
    }

    /// Cast suffix (` as T`) for a `usize` value stored at declared width `target`, from the table.
    fn usize_store_cast_suffix(target: &str) -> Option<String> {
        use crate::type_inference::int_conversion_table::{conversion, Conversion, IntWidth};
        let w = IntWidth::from_name(target)?;
        match conversion(IntWidth::Usize, w) {
            Conversion::Widen | Conversion::LossyAs => Some(format!(" as {}", w.rust_name())),
            Conversion::Same | Conversion::Error => None,
        }
    }

    /// The table converts an `int` (`i64`) into declared width `target` at a store.
    fn int_stores_into(target: &str) -> bool {
        use crate::type_inference::int_conversion_table::{is_implicit, IntWidth};
        IntWidth::from_name(target).is_some_and(|w| is_implicit(IntWidth::I64, w))
    }

    /// A `usize`-producing value (`v.len()`, `s.len()`, ...) stored where the program declared an `int`
    /// field or binding is converted at the store (plan C4: one width owner; the language `int` is i64).
    pub(in crate::codegen::rust) fn convert_usize_into_declared_int(
        &self,
        expr_str: &mut String,
        expr: &Expression<'ast>,
        declared: &Type,
    ) {
        if let Some(target) = Self::declared_int_target_name(declared) {
            self.maybe_cast_usize_to_int_target(expr_str, expr, Some(target));
        } else if let Type::Option(payload) = declared {
            if let Some(target) = Self::declared_int_target_name(payload) {
                self.convert_option_usize_into_int(expr_str, expr, target);
            }
        }
    }

    /// B2+ at an `Option<usize>` position result (`xs.position(..)`, `xs.index_of(x)`) meeting a declared `Option<int>`:
    /// the `Some` payload goes through the integer conversion (a position always fits an `int`). The result type
    /// comes from the std declaration (`position` yields an index), never from the receiver's or the callee's name.
    pub(in crate::codegen::rust) fn convert_option_usize_into_int(
        &self,
        expr_str: &mut String,
        expr: &Expression<'ast>,
        target: &str,
    ) {
        if expr_str.contains(".map(|wj_pos| wj_pos as ") || !self.expression_is_option_usize(expr) {
            return;
        }
        let Some(suffix) = Self::usize_store_cast_suffix(target) else {
            return;
        };
        *expr_str = format!("{expr_str}.map(|wj_pos| wj_pos{suffix})");
    }

    /// The expression is an `Option<usize>`: a surface/inferred index result, or the iterator `position` adapter
    /// on a receiver whose own type does not define `position`.
    fn expression_is_option_usize(&self, expr: &Expression<'ast>) -> bool {
        if let Some(Type::Option(inner)) = self.infer_expression_type(expr) {
            if matches!(&*inner, Type::Custom(n) if n == "usize") {
                return true;
            }
        }
        let Expression::MethodCall { object, method, arguments, .. } = expr else {
            return false;
        };
        crate::type_classification::is_iterator_position_adapter(method)
            && arguments.len() == 1
            && !self.receiver_defines_method(self.infer_type_name(object).as_deref(), method)
    }

    /// Cast a `usize`-producing expression to the target int type when needed.
    ///
    /// Handles: `expr` → `(expr) as i64`, `(expr) as i32`, or no-op when target
    /// is already `usize` or unknown.
    pub(in crate::codegen::rust) fn maybe_cast_usize_to_int_target(
        &self,
        expr_str: &mut String,
        expr: &Expression<'ast>,
        target_type: Option<&str>,
    ) {
        if let Some(t) = target_type {
            if Self::usize_store_cast_suffix(t).is_some() {
                if let Expression::Call {
                    function,
                    arguments,
                    ..
                } = expr
                {
                    if arguments.len() == 1 {
                        // Language-level int payloads: `Some(len)` / `Ok(len)` (P3.681).
                        let payload_ctor = match &**function {
                            Expression::Identifier { name, .. }
                                if name == "Some" || name.ends_with("::Some") =>
                            {
                                Some("Some")
                            }
                            Expression::Identifier { name, .. }
                                if name == "Ok" || name.ends_with("::Ok") =>
                            {
                                Some("Ok")
                            }
                            _ => None,
                        };
                        if let Some(ctor) = payload_ctor {
                            let (_, inner) = &arguments[0];
                            let inner_is_usize = self.expression_produces_usize(inner)
                                || self.infer_expression_type_is_usize(inner);
                            if inner_is_usize {
                                let cast_suffix = Self::usize_store_cast_suffix(t).unwrap_or_default();
                                let cast_suffix = cast_suffix.as_str();
                                let bare_prefix = format!("{ctor}(");
                                if expr_str.starts_with(&bare_prefix) && expr_str.ends_with(')') {
                                    let inner_part = expr_str
                                        [bare_prefix.len()..expr_str.len().saturating_sub(1)]
                                        .trim();
                                    let base = inner_part
                                        .strip_suffix(".clone()")
                                        .unwrap_or(inner_part)
                                        .trim();
                                    *expr_str = format!("{ctor}({base}{cast_suffix})");
                                    return;
                                }
                                // E0282 turbofish: `Some::<i64>(i)` / `Ok::<i64>(i)`.
                                let turbo_prefix = format!("{ctor}::<");
                                if expr_str.starts_with(&turbo_prefix) {
                                    if let Some(open_paren) = expr_str.rfind('(') {
                                        if expr_str.ends_with(')') {
                                            let inner_part =
                                                expr_str[open_paren + 1..expr_str.len() - 1].trim();
                                            let base = inner_part
                                                .strip_suffix(".clone()")
                                                .unwrap_or(inner_part)
                                                .trim();
                                            let prefix = &expr_str[..=open_paren];
                                            *expr_str = format!("{prefix}{base}{cast_suffix})");
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let Some(cast_suffix) = target_type.and_then(Self::usize_store_cast_suffix) else {
            return;
        };
        let cast_suffix = cast_suffix.as_str();

        let rhs_is_usize = self.expression_produces_usize(expr)
            || self.method_call_rust_emits_usize(expr)
            || matches!(
                expr,
                Expression::Identifier { name, .. }
                    if self.usize_variables.contains(name.as_str())
                        || self.identifier_emits_as_usize(name)
                        // `let mut j = 0` may emit `0_usize` without staying in
                        // `usize_variables` once recorded as a literal-init counter. It may as well be the
                        // `i64` it was written as: a store that `i64` does not convert into is left to the
                        // type error (`n as u32` cut `5000000000` to `705032704`).
                        || (self.literal_init_wj_int_loop_counters.contains(name.as_str())
                            && target_type.is_some_and(Self::int_stores_into))
            );
        if rhs_is_usize && !expr_str.contains(" as i64") && !expr_str.contains(" as i32") && !expr_str.contains(cast_suffix) {
            // Copy usize may have a stale `.clone()` from auto-clone; drop it before the width cast.
            let base = expr_str
                .strip_suffix(".clone()")
                .unwrap_or(expr_str.as_str())
                .trim();
            // `as` binds tighter than `+`/`-`: `i + 1_usize as i64` is invalid.
            // Parenthesize non-atomic RHSes (`(i + 1_usize) as i64`).
            let needs_parens = base.chars().any(|c| {
                matches!(
                    c,
                    '+' | '-' | '*' | '/' | '%' | '|' | '&' | '^' | '<' | '>' | ' '
                )
            }) && !(base.starts_with('(') && base.ends_with(')'));
            *expr_str = if needs_parens {
                format!("({base}){cast_suffix}")
            } else {
                format!("{base}{cast_suffix}")
            };
        }
    }

    /// Rust lowers text/collection size queries to `usize`. Prefer registry
    /// `usize` returns; fall back to consensus when the receiver type is unknown
    /// or only known as Rust `str`.
    fn method_call_rust_emits_usize(&self, expr: &Expression) -> bool {
        let (method, object) = match expr {
            Expression::MethodCall { method, object, .. } => (method.as_str(), &**object),
            // `json.len(v)` / `strings.len(s)` parse as Call(FieldAccess), often with args.
            Expression::Call { function, .. } => {
                if let Expression::FieldAccess { object, field, .. } = &**function {
                    (field.as_str(), &**object)
                } else {
                    return false;
                }
            }
            _ => return false,
        };
        // `strings.len(s)` — registry `strings::len` → usize (module is not a receiver type). The registry's own
        // entry is read before its global chain (`get_signature`), so `json.len` → `usize` from windjammer_runtime.
        if let Expression::Identifier { name, .. } = object {
            let key = format!("{name}::{method}");
            let stdlib = crate::analyzer::SignatureRegistry::stdlib();
            if let Some(baseline) = stdlib.get_signature(&key) {
                if baseline
                    .return_type
                    .as_ref()
                    .is_some_and(crate::codegen::rust::type_casting::type_is_usize)
                {
                    return true;
                }
            }
            if let Some(ret) = self.runtime_std_module_fn_return_type(name, method) {
                if matches!(ret, Type::Custom(ref n) if n == "usize") {
                    return true;
                }
            }
        }
        let obj_ty = self.infer_expression_type(object);
        let recv = obj_ty.as_ref().and_then(Self::type_to_name);
        let registry = &self.signature_registry;
        let returns_usize = |receiver: Option<&str>| {
            crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                method, receiver, registry,
            )
        };
        if returns_usize(recv.as_deref()) {
            return true;
        }
        // Text receivers share `String::{len,…}` usize APIs.
        if obj_ty
            .as_ref()
            .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
            && returns_usize(Some("String"))
        {
            return true;
        }
        if obj_ty
            .as_ref()
            .is_some_and(crate::type_classification::type_is_vec_container)
            && returns_usize(Some("Vec"))
        {
            return true;
        }
        if let Some(obj_ty) = obj_ty.as_ref() {
            let receiver = Self::type_to_name(obj_ty);
            if crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                method,
                receiver.as_deref(),
                &self.signature_registry,
            ) {
                return true;
            }
        }
        // Unknown receiver: registry consensus only — never invent usize from
        // hardcoded String/Vec method-name fallbacks.
        returns_usize(None)
    }

    /// Cast an index expression to `usize` if needed for Rust array/Vec indexing.
    ///
    /// Handles: int→usize cast, i64/int cast rewrite, usize variable skip,
    /// non-negative literal skip, binary expression parenthesization.
    pub(in crate::codegen::rust) fn identifier_emits_as_usize(&self, name: &str) -> bool {
        // P3.679: let-emit i32 counters beat stale prepass `local_var_types = usize`
        // from substring/index formals — otherwise `arg_already_usize` skips `as usize`.
        if self.codegen_i32_binding_names.contains(name) {
            return false;
        }
        self.current_function_params
            .iter()
            .any(|p| p.name == name && matches!(&p.type_, Type::Custom(s) if s == "usize"))
            || self
                .local_var_types
                .get(name)
                .is_some_and(|t| matches!(t, Type::Custom(s) if s == "usize"))
    }

    // index expressions involving u32/i32 locals need an outer `as usize`
    /// even when binary peers temporarily look like usize (`i + 1`).
    fn index_expr_needs_u32_or_i32_usize_cast(&self, index: &Expression<'ast>) -> bool {
        match index {
            Expression::Identifier { name, .. } => {
                let from_local = self.local_var_types.get(name.as_str()).is_some_and(|ty| {
                    matches!(ty, Type::Uint | Type::Int32)
                        || matches!(ty, Type::Custom(n) if n == "u32" || n == "i32")
                });
                let rust_name = self.local_int_rust_type_name_excluding_ambiguous_int(name);
                let from_name = matches!(rust_name, Some("u32") | Some("i32"));
                let from_mixed = matches!(
                    self.int_type_for_mixed_int_codegen(index),
                    crate::type_inference::IntType::U32 | crate::type_inference::IntType::I32
                );
                from_local || from_name || from_mixed
            }
            Expression::Binary { left, right, .. } => {
                self.index_expr_needs_u32_or_i32_usize_cast(left)
                    || self.index_expr_needs_u32_or_i32_usize_cast(right)
            }
            _ => false,
        }
    }

    pub(in crate::codegen::rust) fn maybe_cast_index_to_usize(
        &self,
        idx_str: &mut String,
        index: &Expression<'ast>,
    ) {
        // Binding already emits `usize` (`let mut i: usize`) — never `(i as usize)`.
        if let Expression::Identifier { name, .. } = index {
            if self.identifier_emits_as_usize(name) {
                return;
            }
        }
        // P3.369: binary index already cast the i64 base to usize — do not wrap again.
        if idx_str.contains(" as usize") {
            return;
        }
        // P3.329: float coercion from call-site context must not stick on `[expr]` indices.
        if idx_str.contains(" as f32") {
            *idx_str = idx_str.replace(" as f32", " as usize");
            return;
        }
        if idx_str.contains(" as f64") {
            *idx_str = idx_str.replace(" as f64", " as usize");
            return;
        }
        // user wrote `as i64` / `as i32` on an index place —
        // retarget the cast to usize instead of stacking (`clamped as i64 as usize`).
        for mid in [" as i64", " as i32", " as int"] {
            if let Some(base) = idx_str.strip_suffix(mid) {
                *idx_str = format!("{base} as usize");
                return;
            }
        }
        // u32 (and i32) locals — including `i + 1` binaries — must index as usize.
        // Do this before expression_produces_usize early-return (binary peers often look like usize).
        // Binaries: `({}) as usize` so `as` does not bind tighter than `+`.
        // Identifiers: `(i as usize)` — not `(i) as usize` (array_indexing_i32_test / field index).
        if self.index_expr_needs_u32_or_i32_usize_cast(index) && !idx_str.contains(" as usize") {
            if matches!(index, Expression::Identifier { .. }) {
                *idx_str = format!("{} as usize", idx_str);
            } else {
                *idx_str = format!("({}) as usize", idx_str);
            }
            return;
        }
        // P3.335: concrete `i32` locals always cast for slice/Vec index (before usize inference
        // early-returns that skip cast when numeric inference disagrees with the binding).
        if let Expression::Identifier { name, .. } = index {
            if self.local_int_rust_type_name_excluding_ambiguous_int(name) == Some("i32")
                && !idx_str.contains(" as usize")
            {
                *idx_str = format!("{} as usize", idx_str);
                return;
            }
        }
        if let Expression::Identifier { name, .. } = index {
            if self.local_var_types.get(name.as_str()).is_some_and(|ty| {
                matches!(ty, Type::Int32) || matches!(ty, Type::Custom(n) if n == "i32")
            }) && !idx_str.contains(" as usize")
            {
                *idx_str = format!("{} as usize", idx_str);
                return;
            }
        }
        if self.int_type_for_mixed_int_codegen(index) == crate::type_inference::IntType::I32
            && !idx_str.contains(" as usize")
        {
            *idx_str = format!("{} as usize", idx_str);
            return;
        }
        // Non-negative integer literals infer as usize in index context — no cast needed.
        if let Expression::Literal {
            value: Literal::Int(n),
            ..
        } = index
        {
            if *n >= 0 {
                // Bounds may be pre-emitted with `_i64` before this cast runs (e.g. substring).
                if matches!(self.trailing_printed_width(index), Some(BaseType::I64 | BaseType::I32)) {
                    *idx_str = n.to_string();
                }
                return;
            }
        }
        // Already a usize index form — never double-cast (`0_usize as usize`).
        // WJ `int` literal-init counters (`let mut idx = 0`) may emit as usize after
        // `.len()` promotion — still cast at the index so `[String]` is not indexed by
        // an inferred i64 (vec_int_index) and the gate sees `as usize`.
        if let Expression::Identifier { name, .. } = index {
            if self
                .literal_init_wj_int_loop_counters
                .contains(name.as_str())
                && !idx_str.contains(" as usize")
            {
                *idx_str = format!("{} as usize", idx_str);
                return;
            }
        }
        if idx_str.contains(" as usize") || self.ends_with_printed(index, BaseType::Usize) {
            return;
        }
        if self.infer_expression_type_is_usize(index) {
            if let Expression::Identifier { name, .. } = index {
                let is_i32_scan = self.local_var_types.get(name.as_str()).is_some_and(|ty| {
                    matches!(ty, Type::Int32) || matches!(ty, Type::Custom(n) if n == "i32")
                }) || self.int_type_for_mixed_int_codegen(index)
                    == crate::type_inference::IntType::I32;
                if is_i32_scan && !idx_str.contains(" as usize") {
                    *idx_str = format!("{} as usize", idx_str);
                    return;
                }
                if !is_i32_scan {
                    return;
                }
            } else {
                return;
            }
        }
        if let Expression::Identifier { name, .. } = index {
            // Loop-promoted `int` counters (`while i < vec.len()`) stay i64 in Rust — index still
            // needs `as usize` even when comparison analysis marked them in `usize_variables`.
            if self.identifier_emits_as_usize(name)
                && self.local_int_rust_type_name_excluding_ambiguous_int(name) != Some("i32")
            {
                return;
            }
        } else if self.expression_produces_usize(index) {
            return;
        }
        if let Some(ty) = self.infer_expression_type(index) {
            let needs_usize_cast = matches!(ty, Type::Int | Type::Int32 | Type::Uint)
                || matches!(
                    ty,
                    Type::Custom(name)
                        if name == "int" || name == "i64" || name == "i32" || name == "u32"
                );
            if needs_usize_cast {
                let needs_parens = matches!(index, Expression::Binary { .. });
                if needs_parens {
                    *idx_str = format!("({}) as usize", idx_str);
                } else {
                    *idx_str = format!("{} as usize", idx_str);
                }
                return;
            }
        }
        if idx_str.ends_with("as i64)") || idx_str.ends_with("as int)") {
            let base = idx_str
                .trim_end_matches("as i64)")
                .trim_end_matches("as int)")
                .trim()
                .trim_start_matches('(')
                .trim();
            *idx_str = format!("{} as usize", base);
        } else if idx_str.ends_with("as i64") || idx_str.ends_with("as int") {
            let base = idx_str
                .trim_end_matches("as i64")
                .trim_end_matches("as int")
                .trim();
            *idx_str = format!("{} as usize", base);
        } else if !idx_str.contains(" as ") {
            if let Expression::Identifier { name, .. } = index {
                if self
                    .local_int_rust_type_name_excluding_ambiguous_int(name)
                    == Some("i32")
                {
                    *idx_str = format!("{} as usize", idx_str);
                    return;
                }
            }
            if self.infer_expression_type_is_usize(index) {
                return;
            }
            if let Expression::Identifier { name, .. } = index {
                if self.identifier_emits_as_usize(name) {
                    return;
                }
            }
            let needs_cast = match index {
                Expression::Identifier { name, .. } => !self.identifier_emits_as_usize(name),
                Expression::Literal {
                    value: Literal::Int(n),
                    ..
                } => {
                    if *n >= 0 {
                        let suffixes = ["_usize", "_i32", "_i64", "_u32", "_u64"];
                        for s in &suffixes {
                            if idx_str.ends_with(s) {
                                idx_str.truncate(idx_str.len() - s.len());
                                break;
                            }
                        }
                    }
                    *n < 0
                }
                _ => true,
            };
            if needs_cast {
                let needs_parens = matches!(index, Expression::Binary { .. });
                if needs_parens {
                    *idx_str = format!("({}) as usize", idx_str);
                } else {
                    *idx_str = format!("{} as usize", idx_str);
                }
            }
        }
    }

    /// Rust integer width an expression would emit before unified-int coercion.
    pub(in crate::codegen::rust) fn natural_int_emission_type(
        &self,
        expr: &Expression<'ast>,
    ) -> Option<crate::type_inference::IntType> {
        use crate::type_inference::IntType;
        if self.expression_produces_usize(expr) || self.infer_expression_type_is_usize(expr) {
            return Some(IntType::Usize);
        }
        if let Some(t) = self.infer_expression_type(expr) {
            if let Some(it) = Self::parser_type_to_promotion_int_type(&t) {
                return Some(it);
            }
        }
        None
    }

    /// Narrow/widen a returned integer to the function's declared int width (`-> i32`).
    ///
    /// Default WJ `int` counters emit as `i64`; an explicit `i32` return needs `as i32`
    /// (same ergonomics as `usize` → `int` casts elsewhere).
    pub(in crate::codegen::rust) fn maybe_cast_to_function_return_int_width(
        &self,
        expr_str: &mut String,
        expr: &Expression<'ast>,
    ) {
        use crate::type_inference::int_implicit_casts::{get_cast_suffix, is_safe_implicit_cast};
        use crate::type_inference::IntType;

        let Some(ret) = &self.current_function_return_type else {
            return;
        };
        // The solver fixed this value's width (a returned value's class is the return type's).
        if self.solver_operand_width(expr).is_some() {
            return;
        }
        // `None` is not an integer: a `-> Option<i32>` tail of `None` is never cast (`None as i32`).
        if matches!(expr, Expression::Identifier { name, .. } if name == "None") {
            return;
        }
        // Peel Result/Option so `-> Result<i32, E>` still narrows returned ints.
        let to = match Self::peel_option_result_payload(ret) {
            Type::Int32 => IntType::I32,
            Type::Custom(name) if name == "i32" => IntType::I32,
            Type::Int => IntType::I64,
            Type::Custom(name) if name == "i64" || name == "int" => IntType::I64,
            _ => return,
        };
        if expr_str.contains(" as i32") || expr_str.contains(" as i64") {
            return;
        }
        // Already emitted at target width — never `0_i32 as i32` / `1_i32 as i32`.
        if matches!(to, IntType::I32 | IntType::I64) && self.ends_with_printed_int(expr, to) {
            return;
        }
        let mut from = self.natural_int_emission_type(expr).unwrap_or({
            // Unannotated `let mut count = 0` defaults to WJ `int` → Rust `i64`.
            match expr {
                Expression::Identifier { .. }
                | Expression::Literal {
                    value: Literal::Int(_),
                    ..
                }
                | Expression::Binary { .. } => IntType::I64,
                _ => IntType::Unknown,
            }
        });
        // Numeric inference may unify a counter to `i32` from `-> i32` while codegen still
        // emits default WJ `int` bindings as `i64` (`count += 1_i64`). Prefer emission width.
        if to == IntType::I32 && from == IntType::I32 {
            if let Expression::Identifier { name, .. } = expr {
                let emits_default_i64 = match self.local_var_types.get(name.as_str()) {
                    Some(Type::Int32) => false,
                    Some(Type::Custom(n)) if n == "i32" => false,
                    Some(Type::Int) => true,
                    Some(Type::Custom(n)) if n == "int" || n == "i64" => true,
                    None => true,
                    Some(_) => false,
                };
                if emits_default_i64 {
                    from = IntType::I64;
                }
            } else if matches!(
                expr,
                Expression::Literal {
                    value: Literal::Int(_),
                    ..
                } | Expression::Binary { .. }
            ) {
                // Peer-suffixed i32 lits (`0_i32`) already match `-> i32` — keep from=I32.
                if !self.ends_with_printed(expr, BaseType::I32) {
                    from = IntType::I64;
                }
            }
        }
        if from == IntType::Unknown || from == to {
            return;
        }
        if !is_safe_implicit_cast(from, to) {
            return;
        }
        let suffix = get_cast_suffix(to);
        if let Some(base) = expr_str.strip_suffix(".clone()") {
            if !base.contains(" as ") {
                // Cast to a Copy scalar — drop auto-clone. Keep parens so a
                // later `.clone()` cannot bind tighter than `as` (P3.372).
                *expr_str = format!("({base} as {suffix})");
                return;
            }
        }
        let needs_parens = matches!(expr, Expression::Binary { .. })
            || (expr_str.contains(' ') && !expr_str.starts_with('('));
        if needs_parens {
            *expr_str = format!("({expr_str}) as {suffix}");
        } else {
            *expr_str = format!("{expr_str} as {suffix}");
        }
    }

    /// Cast an if/else branch tail to the solver-unified integer type (e.g. `int` + `len` → `usize`).
    pub(in crate::codegen::rust) fn maybe_cast_branch_tail_to_unified_int(
        &self,
        expr_str: &mut String,
        expr: &Expression<'ast>,
    ) {
        if !self.in_expression_context || self.solver_operand_width(expr).is_some() {
            return;
        }
        let Some(ni) = &self.numeric_inference else {
            return;
        };
        let unified = ni.get_int_type(expr);
        if unified == crate::type_inference::IntType::Unknown {
            return;
        }
        let natural = self.natural_int_emission_type(expr).unwrap_or(unified);
        if natural == unified {
            return;
        }
        use crate::type_inference::int_implicit_casts::{get_cast_suffix, is_safe_implicit_cast};
        if !is_safe_implicit_cast(natural, unified) {
            return;
        }
        if expr_str.contains(" as ") {
            return;
        }
        // Already emitted at unified width — never `0_i32 as i32`.
        use crate::type_inference::IntType as It;
        let already_at_width = matches!(unified, It::I32 | It::I64 | It::U32 | It::U64 | It::Usize)
            && self.ends_with_printed_int(expr, unified);
        if already_at_width {
            return;
        }
        let suffix = get_cast_suffix(unified);
        if let Some(base) = expr_str.strip_suffix(".clone()") {
            // Copy scalar cast — drop auto-clone.
            *expr_str = format!("({base} as {suffix})");
            return;
        }
        let needs_parens = matches!(expr, Expression::Binary { .. });
        if needs_parens {
            *expr_str = format!("({expr_str}) as {suffix}");
        } else {
            *expr_str = format!("{expr_str} as {suffix}");
        }
    }
}

#[cfg(test)]
mod i32_return_width_tests {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    #[test]
    fn trailing_int_counter_into_i32_return_casts() {
        let source = r#"
pub fn count_data_lines(lines: Vec<string>) -> i32 {
    let mut count = 0
    for line in lines {
        count = count + 1
    }
    count
}
"#;
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = Analyzer::new();
        let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
        let mut codegen = CodeGenerator::new(registry, CompilationTarget::Rust);
        let generated = codegen.generate_program(program, &analyzed);
        assert!(
            generated.contains("count as i32"),
            "i32 return must cast i64 counter. Got:\n{generated}"
        );
    }

    #[test]
    fn p3568_auth_len_binding_types() {
        let source = r#"
use std::strings

pub fn json_string_field(body: string, key: string) -> string {
    let marker = "\"${key}\":\""
    let mut i = 0
    let n = strings.len(body)
    let marker_len = strings.len(marker)
    while i + marker_len <= n {
        if strings.substring(body, i, i + marker_len) == marker {
            let start = i + marker_len
            let mut out = ""
            let mut j = start
            while j < n {
                let ch = strings.substring(body, j, j + 1)
                if ch == "\"" {
                    return out
                }
                out = "${out}${ch}"
                j = j + 1
            }
            return ""
        }
        i = i + 1
    }
    ""
}
"#;
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = Analyzer::new();
        let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
        let mut codegen = CodeGenerator::new(registry, CompilationTarget::Rust);
        let generated = codegen.generate_program(program, &analyzed);
        crate::neprintln!("GENERATED:\n{generated}");
        // The counters meet only `strings.len` (usize) and `strings.substring`'s usize formals, so the
        // numeric solver gives them one width, usize (ADR-0028): no cast is needed at the compare or the
        // call. (Earlier expectation: an i64 counter cast at both sites.)
        assert!(generated.contains("let mut i = 0_usize;"), "counter is usize. Got:\n{generated}");
        assert!(generated.contains("while j < n {"), "same-width compare, no cast. Got:\n{generated}");
        assert!(!generated.contains(" as i32"), "no narrowing cast. Got:\n{generated}");
    }
}
