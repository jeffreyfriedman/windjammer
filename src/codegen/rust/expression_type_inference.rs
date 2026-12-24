//! Infers [`Type`] from expressions; stdlib and primitive-float method returns.

use crate::analyzer::SignatureRegistry;
use crate::codegen::rust::CodeGenerator;
use crate::parser::{Expression, Literal, Statement, Type, UnaryOp};

#[allow(clippy::collapsible_match, clippy::collapsible_if)]
impl<'ast> CodeGenerator<'ast> {
    /// Return type of `module.fn` / `module::fn` when `module` is a runtime-std module
    /// (`strings`, `path`, …). Signature-registry keyed as `{module}::{fn}` — no method-name lists.
    pub(in crate::codegen::rust) fn runtime_std_module_fn_return_type(
        &self,
        module: &str,
        fn_name: &str,
    ) -> Option<Type> {
        let resolved = self
            .module_alias_map
            .get(module)
            .map(|s| s.as_str())
            .unwrap_or(module);
        if !(self.is_imported_runtime_std_module(module)
            || crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(resolved)
            || crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(module))
        {
            return None;
        }
        let key = format!("{resolved}::{fn_name}");
        self.get_signature_with_global(&key)
            .and_then(|sig| sig.return_type.clone())
    }

    /// `TypeName::assoc` return type from the signature registry (Call or MethodCall form).
    /// No method-name heuristics — drives let-binding typing for Borrowed-string coercion.
    fn infer_associated_fn_return_type(&self, type_name: &str, method: &str) -> Option<Type> {
        if !type_name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let resolve_self = |ty: &Type| -> Type {
            match ty {
                Type::Custom(n) if n == "Self" || n == type_name => {
                    if type_name == "String" {
                        Type::String
                    } else {
                        Type::Custom(type_name.to_string())
                    }
                }
                Type::Custom(n) if n == "String" => Type::String,
                other => other.clone(),
            }
        };
        let qualified = format!("{type_name}::{method}");
        if let Some(sig) = self.get_signature_with_global(&qualified) {
            if let Some(ret) = &sig.return_type {
                return Some(resolve_self(ret));
            }
            if !sig.has_self_receiver {
                return Some(if type_name == "String" {
                    Type::String
                } else {
                    Type::Custom(type_name.to_string())
                });
            }
        }
        if let Some(ms) = self.lookup_method_signature(type_name, method) {
            if let Some(ret) = &ms.return_type {
                return Some(resolve_self(ret));
            }
        }
        // Cold pass / missing meta: prefer typing the local as the nominal type so later
        // method coercion can resolve Borrowed string formals.
        Some(if type_name == "String" {
            Type::String
        } else {
            Type::Custom(type_name.to_string())
        })
    }

    /// `f32::sin` / `f64::ln` etc. return the same float type as the receiver.
    fn rust_primitive_float_method_return_type(
        receiver: Option<&Type>,
        method: &str,
    ) -> Option<Type> {
        let recv = receiver?;
        if !crate::codegen::rust::stdlib_method_traits::method_preserves_float_receiver(
            method,
            Some(recv),
            SignatureRegistry::stdlib(),
        ) {
            return None;
        }
        crate::codegen::rust::stdlib_method_traits::float_primitive_name(recv)
            .map(|n| Type::Custom(n.to_string()))
    }

    /// Inner payload for stdlib guard/smart-pointer wrappers (`MutexGuard<T>` → `T`).
    fn stdlib_guard_inner_payload(var_type: &Type) -> Option<Type> {
        match var_type {
            Type::Parameterized(name, args) if args.len() == 1 => {
                let leaf = crate::type_classification::type_name_leaf(name);
                if matches!(leaf, "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard") {
                    Some(args[0].clone())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn field_type_on_named_struct(&self, struct_type: &Type, field: &str) -> Option<Type> {
        let type_name = match struct_type {
            Type::Custom(n) => n.as_str(),
            Type::Reference(inner) | Type::MutableReference(inner) => match inner.as_ref() {
                Type::Custom(n) => n.as_str(),
                _ => return None,
            },
            _ => return None,
        };
        let base_name = type_name.split('<').next().unwrap_or(type_name);
        self.struct_field_types
            .get(type_name)
            .or_else(|| self.struct_field_types.get(base_name))
            .and_then(|fields| fields.get(field).cloned())
    }

    /// The type a tuple literal stores for `e`: a Copy payload bound by reference (`match &x { V(r) => (r, 0.0) }`)
    /// is stored by value (`(*r, 0.0)`).
    fn tuple_element_type(&self, e: &Expression<'ast>) -> Option<Type> {
        let ty = self.infer_expression_type(e)?;
        match (&ty, e) {
            (Type::Reference(inner), Expression::Identifier { name, .. }) if self.borrowed_iterator_vars.contains(name) && self.is_type_copy(inner) => Some((**inner).clone()),
            _ => Some(ty),
        }
    }

    /// Try to infer the Type of an expression from local variable tracking and function parameters.
    pub(in crate::codegen::rust) fn infer_expression_type(
        &self,
        expr: &Expression,
    ) -> Option<Type> {
        match expr {
            Expression::Identifier { name, .. } => {
                // Check local variable types first
                if let Some(t) = self.local_var_types.get(name) {
                    return Some(t.clone());
                }
                if let Some(t) = self.module_const_type_for_binding(name) {
                    return Some(t.clone());
                }
                if let Some(prim) =
                    crate::type_classification::copy_primitive_associated_path_type(name)
                {
                    return Some(Type::Custom(prim.to_string()));
                }
                // `WeatherType::Clear` is a unit-enum constructor — type is the enum.
                if crate::type_classification::is_enum_variant_constructor_path(name) {
                    if let Some((ty, _)) = name.rsplit_once("::") {
                        let ty = ty.rsplit("::").next().unwrap_or(ty);
                        return Some(Type::Custom(ty.to_string()));
                    }
                }
                // Check function parameters
                for param in &self.current_function_params {
                    if param.name == *name {
                        return Some(param.type_.clone());
                    }
                }
                // In impl blocks, identifiers may refer to struct fields (implicit self)
                // e.g., `mouse_x` in `impl Game` → `self.mouse_x` → type is Game.mouse_x's type
                if self.in_impl_block && self.current_struct_fields.contains(name) {
                    if let Some(struct_name) = &self.current_struct_name {
                        if let Some(fields) = self.lookup_struct_field_types(struct_name) {
                            if let Some(field_type) = fields.get(name.as_str()) {
                                return Some(field_type.clone());
                            }
                        }
                    }
                }
                None
            }
            // obj.field → look up field type from struct_field_types
            // Supports: self.field, var.field, and nested: self.config.max_size
            Expression::FieldAccess { object, field, .. } => {
                // Resolve the object's type first
                if let Expression::Identifier { name, .. } = &**object {
                    if name == "self" {
                        // self.field → current struct's field type
                        // TDD FIX: Also try base name for generic types
                        // e.g., "ComponentArray<T>" → try "ComponentArray"
                        if let Some(struct_name) = &self.current_struct_name {
                            let base = struct_name
                                .split('<')
                                .next()
                                .unwrap_or(struct_name.as_str());
                            if let Some(fields) = self
                                .lookup_struct_field_types(struct_name)
                                .or_else(|| self.lookup_struct_field_types(base))
                            {
                                if let Some(field_type) = fields.get(field.as_str()) {
                                    return Some(field_type.clone());
                                }
                            }
                        }
                        // P3.367: `fn update(self: PassState)` — no impl `current_struct_name`
                        if let Some(self_ty) = self
                            .current_function_params
                            .iter()
                            .find(|p| p.name == "self")
                            .map(|p| p.type_.clone())
                        {
                            let struct_name = match Self::peel_option_result_payload(&self_ty) {
                                Type::Custom(n) => Some(n.as_str()),
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    match Self::peel_option_result_payload(inner.as_ref()) {
                                        Type::Custom(n) => Some(n.as_str()),
                                        _ => None,
                                    }
                                }
                                _ => None,
                            };
                            if let Some(struct_name) = struct_name {
                                let base = struct_name.split('<').next().unwrap_or(struct_name);
                                if let Some(fields) = self
                                    .lookup_struct_field_types(struct_name)
                                    .or_else(|| self.lookup_struct_field_types(base))
                                {
                                    if let Some(field_type) = fields.get(field.as_str()) {
                                        return Some(field_type.clone());
                                    }
                                }
                            }
                        }
                    } else {
                        // var.field → look up var's type, then its field
                        // Check local variables first, then function parameters
                        let var_type =
                            self.local_var_types
                                .get(name.as_str())
                                .cloned()
                                .or_else(|| {
                                    self.current_function_params
                                        .iter()
                                        .find(|p| p.name == *name)
                                        .map(|p| p.type_.clone())
                                });
                        if let Some(var_type) = var_type {
                            if let Some(elem_ty) =
                                Self::tuple_field_type_from_var_type(&var_type, field)
                            {
                                return Some(elem_ty);
                            }
                            let type_name = match &var_type {
                                Type::Custom(n) => n.as_str(),
                                // Handle references: &Recipe → Recipe, &mut Recipe → Recipe
                                Type::Reference(inner) | Type::MutableReference(inner) => {
                                    match inner.as_ref() {
                                        Type::Custom(n) => n.as_str(),
                                        _ => "",
                                    }
                                }
                                _ => "",
                            };
                            if let Some(field_type) =
                                self.field_type_on_named_struct(&var_type, field)
                            {
                                return Some(field_type);
                            }
                            if let Some(inner) = Self::stdlib_guard_inner_payload(&var_type) {
                                if let Some(field_type) =
                                    self.field_type_on_named_struct(&inner, field)
                                {
                                    return Some(field_type);
                                }
                            }
                            // Qualified name fallback: when simple name lookup fails
                            // (e.g., ambiguous struct names across modules), try
                            // qualifying with the current module path.
                            if !type_name.is_empty() {
                                if let Some(src_root) = self.library_source_root.as_ref() {
                                    if !self.current_wj_file.as_os_str().is_empty() {
                                        if let Some(module_path) =
                                            crate::analyzer::type_collector::wj_file_to_module_path(
                                                src_root,
                                                &self.current_wj_file,
                                            )
                                        {
                                            let key = crate::type_inference::struct_field_registry::qualify_struct_key(
                                                &module_path,
                                                type_name,
                                            );
                                            if let Some(fields) = self.struct_field_types.get(&key)
                                            {
                                                if let Some(field_type) = fields.get(field.as_str())
                                                {
                                                    return Some(field_type.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if let Some(t) = self.module_const_types.get(field.as_str()) {
                            // `module::CONST` / `station_builder::MAT_TRIM` —
                            // object is a module path prefix (not a typed local). Library-wide
                            // const types are folded into `module_const_types` (P3.280).
                            return Some(t.clone());
                        } else if crate::type_classification::is_copy_primitive(name) {
                            // `f32::MAX` / `i32::MIN`: associated const on a Copy primitive
                            // has that primitive type — never treat as an untyped reuse path.
                            return Some(Type::Custom(name.clone()));
                        } else if let Some(ft) = self.unique_registered_struct_field_type(field) {
                            // `Ok(g) => g.data.get` — match binding may lack a type until
                            // Mutex::lock is resolved. A unique registered `data: HashMap<…>`
                            // still types the field so HashMap::get (`&K`) is used.
                            return Some(ft);
                        }
                    }
                } else {
                    // Nested field access: self.config.max_size, obj.inner.field, etc.
                    // Recursively resolve the object's type, then look up the field
                    if let Some(obj_type) = self.infer_expression_type(object) {
                        if let Some(elem_ty) =
                            Self::tuple_field_type_from_var_type(&obj_type, field)
                        {
                            return Some(elem_ty);
                        }
                        let type_name = match &obj_type {
                            Type::Custom(n) => n.as_str(),
                            // Handle references: &Config → Config
                            Type::Reference(inner) | Type::MutableReference(inner) => {
                                match inner.as_ref() {
                                    Type::Custom(n) => n.as_str(),
                                    _ => "",
                                }
                            }
                            _ => "",
                        };
                        if !type_name.is_empty() {
                            // Also try stripping generic params: "Config<T>" → "Config"
                            let base_name = type_name.split('<').next().unwrap_or(type_name);
                            if let Some(fields) = self
                                .struct_field_types
                                .get(type_name)
                                .or_else(|| self.struct_field_types.get(base_name))
                            {
                                if let Some(field_type) = fields.get(field.as_str()) {
                                    return Some(field_type.clone());
                                }
                            }
                        }
                    }
                }
                self.unique_registered_struct_field_type(field)
            }
            // &expr or &mut expr → Reference(inner_type)
            Expression::Unary {
                op: crate::parser::UnaryOp::Ref,
                operand,
                ..
            } => self
                .infer_expression_type(operand)
                .map(|t| Type::Reference(Box::new(t))),
            Expression::Unary {
                op: crate::parser::UnaryOp::MutRef,
                operand,
                ..
            } => self
                .infer_expression_type(operand)
                .map(|t| Type::MutableReference(Box::new(t))),
            // *expr → unwrap Reference/MutableReference to get inner type
            Expression::Unary {
                op: crate::parser::UnaryOp::Deref,
                operand,
                ..
            } => self.infer_expression_type(operand).map(|t| match t {
                Type::Reference(inner) | Type::MutableReference(inner) => *inner,
                _ => t,
            }),
            // `-1` / `!flag` keep the operand's type so
            // `[(-1, 0), …]` infers as `[(i64,i64); N]` (Copy) and index
            // destructure does not fall through to `.clone()`.
            Expression::Unary {
                op: crate::parser::UnaryOp::Neg | crate::parser::UnaryOp::Not,
                operand,
                ..
            } => self.infer_expression_type(operand),
            // Method calls: look up return type from method_return_types registry
            // and signature registry (for cross-file method resolution)
            Expression::MethodCall {
                object,
                method,
                type_args,
                ..
            } => {
                if let Some(t) = self.enumerable_call_type(expr) {
                    return Some(t); // ADR-0018 enumerable surface (stdlib_surface)
                }
                // Explicit turbofish return target: `collect::<Vec<char>>()`, …
                // Without this, `let codepoints = ….collect::<Vec<_>>()` never
                // enters `local_var_types`, so `codepoints.remove` had no receiver
                // and flaked across HashMap/Vec `remove` homonyms.
                if let Some(args) = type_args.as_ref() {
                    if args.len() == 1 {
                        let annotated = &args[0];
                        if crate::type_classification::type_to_registry_base(annotated).is_some() {
                            return Some(annotated.clone());
                        }
                    }
                }
                // WJ `.string()` / Rust `.to_string()` are language-level owned conversions.
                // Do not inherit `String::to_string` → `Self` (that types `i32.to_string()`
                // as i32 and later Borrow-peels to `&self.rows`).
                if crate::type_classification::is_language_level_owned_string_convert(method) {
                    return Some(Type::String);
                }
                // Runtime-std free functions parsed as MethodCall: `strings.len(s)`.
                // Registry key is `strings::len` (not `String::len`); resolve before
                // receiver-typed / consensus usize probes that miss module callees.
                if let Expression::Identifier {
                    name: module_or_type,
                    ..
                } = &**object
                {
                    if let Some(ret) = self.unshadowed_module_fn_return_type(module_or_type, method) {
                        return Some(ret);
                    }
                    // Associated functions: `TypeName::assoc()` (may parse as MethodCall).
                    if module_or_type
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_uppercase())
                    {
                        if let Some(ret) =
                            self.infer_associated_fn_return_type(module_or_type, method)
                        {
                            return Some(ret);
                        }
                    }
                }
                // Prefer usize returns from the signature registry (len/capacity/…).
                let obj_ty_early = self.infer_expression_type(object);
                let recv_early = obj_ty_early.as_ref().and_then(Self::type_to_name);
                let usize_recv = match recv_early.as_deref() {
                    Some("str") => Some("String"),
                    other => other,
                };
                if crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                    method,
                    usize_recv,
                    &self.signature_registry,
                ) || crate::codegen::rust::stdlib_method_traits::method_returns_usize_qualified(
                    method,
                    None,
                    &self.signature_registry,
                ) {
                    return Some(Type::Custom("usize".to_string()));
                }
                // Type-preserving methods (registry return `Self`) keep the receiver type.
                if crate::codegen::rust::stdlib_method_traits::method_is_type_preserving_qualified(
                    method,
                    recv_early.as_deref(),
                    &self.signature_registry,
                ) {
                    if let Some(ty) = obj_ty_early {
                        return Some(ty);
                    }
                }
                // Option/Result owned-self adapters: peel wrapper from receiver type.
                if let Some(obj_type) = obj_ty_early.as_ref() {
                    match obj_type {
                        Type::Option(inner)
                            if crate::codegen::rust::stdlib_method_traits::option_owned_self_method(
                                method,
                                &self.signature_registry,
                            ) =>
                        {
                            return Some(self.option_adapter_payload(expr, inner));
                        }
                        Type::Result(ok, _)
                            if crate::codegen::rust::stdlib_method_traits::result_owned_self_method(
                                method,
                                &self.signature_registry,
                            ) =>
                        {
                            return Some((**ok).clone());
                        }
                        _ => {}
                    }
                }
                // Iterator methods: prefer signature `Iterator<item>` (substituted),
                // else collapse to the collection so extract_iterator_element_type
                // can peel Vec/map entry types. Collapsing a map for `.values()`/
                // `.keys()` wrongly yields `(K, V)` (P3.646 `count as usize`).
                //
                // IMPORTANT: reuse `obj_ty_early` — do NOT re-infer `object`.
                // Re-walking the receiver at each MethodCall link is ~3^depth on
                // builder chains (scenario_presets.wj hung at depth ~32).
                if let Some(obj_type) = obj_ty_early.as_ref() {
                    let receiver = Self::type_to_name(obj_type);
                    if crate::codegen::rust::stdlib_method_traits::method_returns_iterable_qualified(
                        method,
                        receiver.as_deref(),
                        &self.signature_registry,
                    ) {
                        let specialized = self
                            .registry_method_return_type(obj_type, method)
                            .or_else(|| {
                                let base = receiver
                                    .as_deref()
                                    .map(|r| r.split('<').next().unwrap_or(r))?;
                                let leaf = base.rsplit("::").next().unwrap_or(base);
                                self.lookup_method_signature(leaf, method)
                                    .and_then(|ms| ms.return_type.as_ref())
                                    .map(|ret| Self::substitute_stdlib_generics(ret, obj_type))
                            });
                        if let Some(ret) = specialized {
                            if let Some(item) = crate::type_classification::iterator_item(&ret) {
                                // Synthetic Vec<item> → extract_iterator_element_type.
                                return Some(Type::Vec(Box::new(item.clone())));
                            }
                            if !crate::type_classification::is_untyped_iterator(&ret) {
                                return Some(ret);
                            }
                        }
                        return Some(obj_type.clone());
                    }
                }
                if let Some(t) = Self::rust_primitive_float_method_return_type(
                    obj_ty_early.as_ref(),
                    method.as_str(),
                ) {
                    return Some(t);
                }
                // Prefer signature-registry return types (stdlib_meta) over hardcoded
                // method-name tables — `String::trim` → `&str`, `HashMap::get` → `Option<&V>`.
                // Must cover Parameterized/Vec/Option receivers via `type_to_name`.
                if let Some(obj_type) = obj_ty_early.as_ref() {
                    if let Some(ret) = self.registry_method_return_type(obj_type, method) {
                        // WJ `Map::get -> Option<V>` is surface sugar. Rust `HashMap::get`
                        // returns `Option<&V>` — match arms must see the reference so
                        // non-Copy payloads clone (P3.638).
                        if let Some(shared) =
                            self.map_shared_get_option_ref_return(obj_type, method, &ret)
                        {
                            return Some(shared);
                        }
                        return Some(ret);
                    }
                }
                // Look up from the method return type registry (populated during impl generation)
                if let Some(t) = self.method_return_types.get(method.as_str()) {
                    return Some(t.clone());
                }
                // No type context available — don't do bare lookup to avoid
                // picking a different type's method (e.g., "new" → wrong type).
                None
            }
            // Block expression: infer from the last statement's expression
            // Handles: let x = { if cond { 64.0 } else { 32.0 } }
            Expression::Block { statements, .. } => {
                if let Some(last_stmt) = statements.last() {
                    match last_stmt {
                        Statement::Expression { expr, .. } => self.infer_expression_type(expr),
                        Statement::If { then_block, .. } => {
                            // Infer from the then branch's last expression
                            if let Some(last) = then_block.last() {
                                if let Statement::Expression { expr, .. } = last {
                                    return self.infer_expression_type(expr);
                                }
                            }
                            None
                        }
                        Statement::Match { value, arms, .. } => {
                            self.infer_match_expression_type(value, arms)
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
            // Literal expressions: unsuffixed ints are WJ `int` (i64). Narrow widths
            // (`i32` ranges, `usize` indices) come from assignment_int_target / peers —
            // not from treating bare literals as i32 (that split `year % 400` → i64 % i32).
            Expression::Literal { value, .. } => match value {
                Literal::Int(_) => Some(Type::Int),
                // `0_usize`, `256_i64`, etc. — map suffix to Rust primitive name for comparisons/codegen.
                Literal::IntSuffixed(_, suffix) => Some(Type::Custom(suffix.clone())),
                Literal::Float(_) => Some(Type::Float),
                Literal::Bool(_) => Some(Type::Bool),
                Literal::String(_) => Some(Type::String),
                _ => None,
            },
            // Binary operations: infer from operands (result usually matches operand type).
            // P3.280: when one side is default WJ `int` (i64) and the other is a specific width from a non-literal (i32 const/param), prefer the specific width so
            // `let cx = VIEWER_GRID / 2` records i32. Never let an untyped literal's
            // default int steal width from a typed peer (`year % 400` stays i64).
            Expression::Binary { op, .. } if crate::codegen::rust::operators::yields_bool(op) => Some(Type::Bool),
            Expression::Binary { left, right, .. } => {
                let l = self.infer_expression_type(left);
                let r = self.infer_expression_type(right);
                let untyped_int_lit = |e: &Expression<'_>| {
                    crate::codegen::rust::type_casting::expression_is_literal_only_int(e)
                };
                if untyped_int_lit(left) && r.is_some() { return r; } // a literal-only operand takes its typed peer's type
                if untyped_int_lit(right) && l.is_some() { return l; }
                match (l, r) {
                    (Some(a), Some(b)) if a != b => {
                        let is_u32 = |t: &Type| {
                            matches!(t, Type::Uint) || matches!(t, Type::Custom(n) if n == "u32")
                        };
                        // P3.578: `n / 2` with `n: u32` must stay u32 — do not let the
                        // untyped literal's default WJ `int` widen the binding (paint half).
                        if is_u32(&a) && untyped_int_lit(right) {
                            Some(a)
                        } else if is_u32(&b) && untyped_int_lit(left) {
                            Some(b)
                        } else if matches!(a, Type::Int)
                            && Self::assignment_target_needs_int_codegen_context(&b)
                            && !matches!(b, Type::Int)
                            && !untyped_int_lit(right)
                        {
                            Some(b)
                        } else if matches!(b, Type::Int)
                            && Self::assignment_target_needs_int_codegen_context(&a)
                            && !matches!(a, Type::Int)
                            && !untyped_int_lit(left)
                        {
                            Some(a)
                        } else if matches!(a, Type::Int) || matches!(b, Type::Int) {
                            Some(Type::Int)
                        } else {
                            Some(a)
                        }
                    }
                    (Some(t), _) | (_, Some(t)) => Some(t),
                    (None, None) => None,
                }
            }
            Expression::TryOp { expr, .. } => self.try_payload_type(expr),
            Expression::Cast { type_, .. } => Some(type_.clone()),
            // Call expressions: Type::method(args) → look up return type from signature registry
            // This is critical for Copy-type inference: let u = MathHelper::fade(x) → u is f32
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                // Extract function name for signature lookup
                // Pattern: Type::method() → "Type::method"
                if let Expression::FieldAccess { object, field, .. } = function {
                    if let Expression::Identifier {
                        name: type_name, ..
                    } = object
                    {
                        if let Some(ret) = self.runtime_std_module_fn_return_type(type_name, field)
                        {
                            return Some(ret);
                        }
                        if let Some(ret) = self.infer_associated_fn_return_type(type_name, field) {
                            return Some(ret);
                        }
                    }
                    // Instance call: Call(FieldAccess(receiver, method), args) — same return type
                    // rules as MethodCall so we do not fall through to unqualified `acos` → f64.
                    let recv_ty = self.infer_expression_type(object);
                    if let Some(ref ot) = recv_ty {
                        if let Some(ret) = self.registry_method_return_type(ot, field) {
                            return Some(ret);
                        }
                    }
                    if let Some(t) = Self::rust_primitive_float_method_return_type(
                        recv_ty.as_ref(),
                        field.as_str(),
                    ) {
                        return Some(t);
                    }
                }
                // Pattern: simple function call → "function_name"
                // Also: collapsed `Type::assoc` path as a single Identifier (`HashMap::new`).
                if let Expression::Identifier { name, .. } = function {
                    // `Some(x)` / `Ok(x)` constructors — match bindings need the payload type
                    // so `g.data.get(key)` resolves as HashMap::get (P3.288), not an Owned
                    // `get` homonym that emits `key.to_string()`.
                    if matches!(name.as_str(), "Some" | "Option::Some") {
                        if let Some((_, arg)) = arguments.first() {
                            if let Some(inner) = self.infer_expression_type(arg) {
                                return Some(Type::Option(Box::new(inner)));
                            }
                        }
                    }
                    if matches!(name.as_str(), "Ok" | "Result::Ok") {
                        if let Some((_, arg)) = arguments.first() {
                            if let Some(inner) = self.infer_expression_type(arg) {
                                return Some(Type::Result(
                                    Box::new(inner),
                                    Box::new(Type::Custom("_".into())),
                                ));
                            }
                        }
                    }
                    if matches!(name.as_str(), "Err" | "Result::Err") {
                        if let Some((_, arg)) = arguments.first() {
                            if let Some(err) = self.infer_expression_type(arg) {
                                return Some(Type::Result(
                                    Box::new(Type::Custom("_".into())),
                                    Box::new(err),
                                ));
                            }
                        }
                    }
                    if let Some((type_name, method)) = name.rsplit_once("::") {
                        if type_name
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_uppercase())
                        {
                            if let Some(ret) =
                                self.infer_associated_fn_return_type(type_name, method)
                            {
                                return Some(ret);
                            }
                        }
                    }
                    if let Some(sig) = self.get_signature_with_global(name.as_str()) {
                        // P3.342: instantiate return type from call args so
                        // `let tx = send(pair.0, 7)` is `Sender<i64>`, not `Sender<T>`.
                        return sig.return_type.as_ref().map(|ret| {
                            Self::instantiate_fn_return_from_args(ret, sig, arguments, |arg| {
                                self.infer_expression_type(arg)
                            })
                        });
                    }
                }
                None
            }
            // `vec[i]` → element type (peeling `&Vec<T>`: `vals: &Vec<f32>` yields `f32`; `mask[i]` of
            // `Vec<u8>` is `u8`); `map[&k]` → value type.
            Expression::Index { object, index, .. } => {
                Self::indexed_or_sliced_type(&self.infer_expression_type(object)?, matches!(index, Expression::Range { .. }))
            }
            // `[ (1.0, 0.0, 0.0), … ]` must type as `[ (f32,f32,f32); N ]`
            // so index destructure is Copy and does not `.clone()`.
            Expression::Tuple { elements, .. } => {
                let mut tys = Vec::with_capacity(elements.len());
                for e in elements {
                    tys.push(self.tuple_element_type(e)?);
                }
                Some(Type::Tuple(tys))
            }
            Expression::Array { elements, .. } => {
                let elem = elements
                    .first()
                    .and_then(|e| self.infer_expression_type(e).or_else(|| self.struct_literal_type(e)))?;
                Some(Type::Array(Box::new(elem), elements.len()))
            }
            // TDD FIX: Macro invocations return known types
            // format!() always returns String
            // vec![] returns Vec<T> (but we don't infer T here)
            Expression::MacroInvocation {
                name,
                args,
                ..
            } => {
                match name.as_str() {
                    "format" => Some(Type::String),
                    "panic" => None, // Never returns (diverges)
                    "println" | "print" | "eprintln" | "eprint" => None, // Returns ()
                    "vec" => {
                        // `let v = vec![1.0, 2.0]` must register `Vec<Float>` so `v[i]` knows the
                        // element is Copy and we do not emit `&v[i]` (E0308) or `*&v[i]` (E0614).
                        let elem_ty = args.first().and_then(|e| self.infer_expression_type(e).or_else(|| self.struct_literal_type(e)));
                        elem_ty.map(|t| Type::Vec(Box::new(t)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Rust `HashMap::get` / `BTreeMap::get` yield `Option<&V>` even when the WJ
    /// registry recorded `Option<V>` (P3.638).
    fn map_shared_get_option_ref_return(
        &self,
        receiver: &Type,
        method: &str,
        recorded: &Type,
    ) -> Option<Type> {
        if matches!(recorded, Type::Option(inner) if matches!(inner.as_ref(), Type::Reference(_))) {
            return None;
        }
        let Type::Option(inner) = recorded else {
            return None;
        };
        let recv_name = Self::type_to_name(receiver)?;
        // A receiver of a type this unit declares is that type's own `get`, never the std map's.
        if self.is_unit_declared_type(&recv_name) {
            return None;
        }
        if !self.is_std_map_shared_get_call(method, Some(&recv_name), &self.signature_registry)
            && !self.is_std_map_shared_get_call(
                method,
                Some(&recv_name),
                crate::analyzer::SignatureRegistry::stdlib(),
            )
        {
            return None;
        }
        Some(Type::Option(Box::new(Type::Reference(inner.clone()))))
    }

    /// Look up a method return type from the signature registry with generic substitution.
    ///
    /// Uses [`Self::type_to_name`] so `HashMap<K,V>`, `Vec<T>`, and other parameterized
    /// receivers resolve (`HashMap::get` → `Option<&V>`), not only bare `Custom`/`String`.
    /// `Arc<Mutex<T>>.lock()` peels `Arc`/`Rc`/`Box` so `Mutex::lock` applies.
    pub(in crate::codegen::rust) fn registry_method_return_type(
        &self,
        receiver: &Type,
        method: &str,
    ) -> Option<Type> {
        for recv in Self::deref_method_lookup_receivers(receiver) {
            let Some(type_name) = Self::type_to_name(&recv) else {
                continue;
            };
            let base = type_name.split('<').next().unwrap_or(type_name.as_str());
            let leaf = base.rsplit("::").next().unwrap_or(base);
            for candidate in [type_name.as_str(), base, leaf] {
                let qualified = format!("{candidate}::{method}");
                let from_registry = self.get_signature_with_global(&qualified).and_then(|sig| {
                    sig.return_type
                        .as_ref()
                        .map(|ret| Self::substitute_stdlib_generics(ret, &recv))
                });
                // Stdlib MethodSignature table (HashMap::values → Iterator<&V>, P3.646).
                // Prefer parameterized `Iterator<item>` over a bare `Iterator` stub from
                // registry/meta — bare Iterator collapses to the map receiver → `(K, V)`.
                let from_stdlib = self
                    .lookup_method_signature(candidate, method)
                    .and_then(|ms| {
                        ms.return_type
                            .as_ref()
                            .map(|ret| Self::substitute_stdlib_generics(ret, &recv))
                    });
                let pick = match (&from_stdlib, &from_registry) {
                    (Some(s), _) if crate::type_classification::iterator_item(s).is_some() => from_stdlib,
                    (_, Some(r)) if crate::type_classification::iterator_item(r).is_some() => from_registry,
                    (Some(_), Some(r)) if crate::type_classification::is_untyped_iterator(r) => from_stdlib,
                    (Some(t), _) => Some(t.clone()),
                    (_, Some(t)) => Some(t.clone()),
                    _ => None,
                };
                if pick.is_some() {
                    return pick;
                }
            }
        }
        self.declared_generic_return(receiver, method)
    }

    /// `vec[i]` is an element; `vec[a..b]` is a slice of the collection (a `Vec<T>` view), not an element.
    fn indexed_or_sliced_type(collection: &Type, is_range: bool) -> Option<Type> {
        if is_range {
            return Some(crate::codegen::rust::collection_detection::peel_type_reference(collection).clone());
        }
        Self::indexed_type(collection)
    }

    /// A method `std/rust_core.wji` declares on a two-parameter core type (`Result<T, E>::unwrap_err() -> E`) whose
    /// result is one of the type's own parameters: the receiver's argument at that position. The declaration names
    /// the parameter; nothing here knows which method it is.
    fn declared_generic_return(&self, receiver: &Type, method: &str) -> Option<Type> {
        let Type::Result(ok, err) = Self::peel_references(receiver) else { return None };
        let (generics, _, _, ret) = self.core_surface().declared("Result", method)?;
        let (Type::Custom(g) | Type::Generic(g)) = ret? else { return None };
        match generics.iter().position(|x| *x == g)? {
            0 => Some((**ok).clone()),
            1 => Some((**err).clone()),
            _ => None,
        }
    }

    /// Receivers to try for method return lookup: the type itself, then Deref payloads.
    fn deref_method_lookup_receivers(receiver: &Type) -> Vec<Type> {
        let peeled = Self::peel_references(receiver).clone();
        let mut out = vec![peeled.clone()];
        // `&str` (`s.trim()`) has the methods the surface declares on `String`: `s.trim().to_lowercase()` is a `String`.
        if matches!(&peeled, Type::Custom(n) if n == "str") {
            out.push(Type::String);
        }
        if let Type::Parameterized(name, args) = &peeled {
            let leaf = crate::type_classification::type_name_leaf(name);
            if matches!(leaf, "Arc" | "Rc" | "Box") && args.len() == 1 {
                out.push(args[0].clone());
            }
        }
        out
    }

    /// When a match/guard binding is untyped, a field name that appears on exactly one
    /// registered struct (same type) still types `g.data` so map-key methods resolve.
    fn unique_registered_struct_field_type(&self, field: &str) -> Option<Type> {
        let mut found: Option<Type> = None;
        for fields in self.struct_field_types.values() {
            let Some(ft) = fields.get(field) else {
                continue;
            };
            match &found {
                None => found = Some(ft.clone()),
                Some(prev) if prev == ft => {}
                Some(_) => return None,
            }
        }
        found
    }

    /// Tuple destructuring via numeric fields: `i_c.0` when `i_c: (usize, char)`.
    fn tuple_field_type_from_var_type(var_type: &Type, field: &str) -> Option<Type> {
        let tuple = match Self::peel_references(var_type) {
            Type::Tuple(elems) => elems,
            _ => return None,
        };
        let idx = field.parse::<usize>().ok()?;
        tuple.get(idx).cloned()
    }

    /// Bind free type params in `ret` by unifying formals with concrete call-arg types.
    fn instantiate_fn_return_from_args(
        ret: &Type,
        sig: &crate::analyzer::FunctionSignature,
        arguments: &[(Option<String>, &Expression<'_>)],
        mut infer_arg: impl FnMut(&Expression<'_>) -> Option<Type>,
    ) -> Type {
        let formals = if !sig.formal_param_types.is_empty() {
            &sig.formal_param_types
        } else {
            &sig.param_types
        };
        let mut subst: std::collections::HashMap<String, Type> = std::collections::HashMap::new();
        for (i, formal) in formals.iter().enumerate() {
            let Some((_, arg)) = arguments.get(i) else {
                continue;
            };
            let Some(actual) = infer_arg(arg) else {
                continue;
            };
            Self::collect_generic_bindings(formal, &actual, &mut subst);
        }
        if subst.is_empty() {
            return ret.clone();
        }
        Self::apply_generic_subst(ret, &subst)
    }

    fn collect_generic_bindings(
        formal: &Type,
        actual: &Type,
        subst: &mut std::collections::HashMap<String, Type>,
    ) {
        let formal = Self::peel_references(formal);
        let actual = Self::peel_references(actual);
        match formal {
            Type::Generic(name) | Type::Custom(name)
                if crate::analyzer::Analyzer::is_generic_type_param(formal) =>
            {
                subst.entry(name.clone()).or_insert_with(|| actual.clone());
            }
            Type::Parameterized(f_base, f_args) => {
                if let Type::Parameterized(a_base, a_args) = actual {
                    if f_base == a_base && f_args.len() == a_args.len() {
                        for (f, a) in f_args.iter().zip(a_args.iter()) {
                            Self::collect_generic_bindings(f, a, subst);
                        }
                    }
                }
            }
            Type::Tuple(f_elems) => {
                if let Type::Tuple(a_elems) = actual {
                    if f_elems.len() == a_elems.len() {
                        for (f, a) in f_elems.iter().zip(a_elems.iter()) {
                            Self::collect_generic_bindings(f, a, subst);
                        }
                    }
                }
            }
            Type::Option(f_inner) => {
                if let Type::Option(a_inner) = actual {
                    Self::collect_generic_bindings(f_inner, a_inner, subst);
                }
            }
            Type::Result(f_ok, f_err) => {
                if let Type::Result(a_ok, a_err) = actual {
                    Self::collect_generic_bindings(f_ok, a_ok, subst);
                    Self::collect_generic_bindings(f_err, a_err, subst);
                }
            }
            Type::Vec(f_inner) => {
                if let Type::Vec(a_inner) = actual {
                    Self::collect_generic_bindings(f_inner, a_inner, subst);
                }
            }
            _ => {}
        }
    }

    fn apply_generic_subst(ty: &Type, subst: &std::collections::HashMap<String, Type>) -> Type {
        match ty {
            Type::Generic(name) | Type::Custom(name)
                if crate::analyzer::Analyzer::is_generic_type_param(ty) =>
            {
                subst.get(name).cloned().unwrap_or_else(|| ty.clone())
            }
            Type::Parameterized(base, args) => Type::Parameterized(
                base.clone(),
                args.iter()
                    .map(|a| Self::apply_generic_subst(a, subst))
                    .collect(),
            ),
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .iter()
                    .map(|e| Self::apply_generic_subst(e, subst))
                    .collect(),
            ),
            Type::Option(inner) => Type::Option(Box::new(Self::apply_generic_subst(inner, subst))),
            Type::Result(ok, err) => Type::Result(
                Box::new(Self::apply_generic_subst(ok, subst)),
                Box::new(Self::apply_generic_subst(err, subst)),
            ),
            Type::Vec(inner) => Type::Vec(Box::new(Self::apply_generic_subst(inner, subst))),
            Type::Reference(inner) => {
                Type::Reference(Box::new(Self::apply_generic_subst(inner, subst)))
            }
            Type::MutableReference(inner) => {
                Type::MutableReference(Box::new(Self::apply_generic_subst(inner, subst)))
            }
            other => other.clone(),
        }
    }

    /// Substitute stdlib generic placeholders (`T`, `K`, `V`) from the concrete receiver type.
    fn substitute_stdlib_generics(ret: &Type, receiver: &Type) -> Type {
        match ret {
            Type::Custom(n) if n == "T" => Self::peeled_collection_element_type(receiver)
                .cloned()
                .or_else(|| match Self::peel_references(receiver) {
                    Type::Parameterized(_, params) if params.len() == 1 => Some(params[0].clone()),
                    _ => None,
                })
                .unwrap_or_else(|| ret.clone()),
            Type::Custom(n) if n == "V" => {
                if let Type::Parameterized(_, params) = Self::peel_references(receiver) {
                    if params.len() >= 2 {
                        return params[1].clone();
                    }
                }
                ret.clone()
            }
            Type::Custom(n) if n == "K" => {
                if let Type::Parameterized(_, params) = Self::peel_references(receiver) {
                    if !params.is_empty() {
                        return params[0].clone();
                    }
                }
                ret.clone()
            }
            Type::Option(inner) => {
                Type::Option(Box::new(Self::substitute_stdlib_generics(inner, receiver)))
            }
            Type::Result(ok, err) => Type::Result(
                Box::new(Self::substitute_stdlib_generics(ok, receiver)),
                Box::new(Self::substitute_stdlib_generics(err, receiver)),
            ),
            Type::Parameterized(name, args) => Type::Parameterized(
                name.clone(),
                args.iter()
                    .map(|a| Self::substitute_stdlib_generics(a, receiver))
                    .collect(),
            ),
            Type::Reference(inner) => {
                Type::Reference(Box::new(Self::substitute_stdlib_generics(inner, receiver)))
            }
            Type::MutableReference(inner) => {
                Type::MutableReference(Box::new(Self::substitute_stdlib_generics(inner, receiver)))
            }
            other => other.clone(),
        }
    }

    /// Strip `&T` / `&mut T` wrappers to get the underlying owned type.
    fn peel_references(ty: &Type) -> &Type {
        match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => Self::peel_references(inner),
            other => other,
        }
    }

    /// True when a WJ type lowers to Rust `()` (unit).
    pub(in crate::codegen::rust) fn expression_type_is_unit(&self, ty: &Type) -> bool {
        matches!(ty, Type::Tuple(ref fields) if fields.is_empty())
    }

    /// Expression statements in void blocks must not leave non-unit values as tail exprs.
    /// Uses inferred/signature return types — no callee name lists.
    pub(in crate::codegen::rust) fn expression_needs_void_discard(
        &self,
        expr: &Expression,
    ) -> bool {
        if let Some(ty) = self.infer_expression_type(expr) {
            return !self.expression_type_is_unit(&ty);
        }
        // Built-ins declare their result in the intrinsic registry (`println`, `assert_eq`: `()`).
        if super::intrinsic_lowering::expression_is_unit_or_diverging_intrinsic(expr) {
            return false;
        }
        if self.declared_unit_call(expr) {
            return false;
        }
        matches!(
            expr,
            Expression::MethodCall { .. }
                | Expression::Call { .. }
                | Expression::Binary { .. }
                | Expression::Unary { .. }
                | Expression::Cast { .. }
                | Expression::Index { .. }
        )
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// A call whose declaration has no result: a project function declared without `-> T`
    /// (`fn note(n: int)`), or a core-surface method declared without one (`Vec::push`).
    fn declared_unit_call(&self, expr: &Expression) -> bool {
        match expr {
            Expression::Call { function, .. } => match &**function {
                Expression::Identifier { name, .. } => {
                    self.get_signature_with_global(name).is_some_and(|sig| sig.return_type.is_none())
                }
                _ => false,
            },
            Expression::MethodCall { object, method, .. } => {
                let Some(recv) = self.infer_expression_type(object) else { return false };
                let recv = match recv {
                    Type::Reference(inner) | Type::MutableReference(inner) => *inner,
                    other => other,
                };
                let Some(name) = crate::ir::stdlib_tables::surface_type_name(&recv) else { return false };
                self.core_surface().declared(name, method).is_some_and(|(_, _, _, ret)| ret.is_none())
            }
            _ => false,
        }
    }

    /// `module::method(..)` return type from the std runtime table, unless a parameter or local named `module` shadows the
    /// module: `net.get(k)` on a binding `net` is the method of its declared type, not `net::get`.
    fn unshadowed_module_fn_return_type(&self, module: &str, method: &str) -> Option<Type> {
        let shadowed = self.local_var_types.contains_key(module) || self.current_function_params.iter().any(|p| p.name == module);
        if shadowed { None } else { self.runtime_std_module_fn_return_type(module, method) }
    }

    /// Payload type of an owned-self `Option` adapter. `opt_ref.unwrap_or(d)` on `Option<&Copy>` is lowered
    /// to `.copied().unwrap_or(d)` (idiom_lowering): the result is the owned value, so a binding of it is
    /// not a reference and must not be dereferenced again.
    fn option_adapter_payload(&self, call: &Expression<'ast>, payload: &Type) -> Type {
        // `idx.unwrap_or(-1)` / `idx ?? -1` on an `Option<usize>`: an `int`, the decision codegen widens by
        if let Expression::MethodCall { method, arguments, .. } = call {
            if self.signed_index_default(arguments, method, Some(&Type::Option(Box::new(payload.clone())))).is_some() {
                return Type::Int;
            }
        }
        if let (Expression::MethodCall { method, arguments, .. }, Type::Reference(pointee)) = (call, payload) {
            let by_ref_default = matches!(arguments.first(), Some((_, Expression::Unary { op: UnaryOp::Ref, .. })));
            if method == "unwrap_or" && arguments.len() == 1 && !by_ref_default && self.is_type_copy(pointee) {
                return (**pointee).clone();
            }
        }
        payload.clone()
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// `call()?` is the success payload of a `Result` / `Option` (`let client = Client::connect(..)?`).
    fn try_payload_type(&self, expr: &Expression<'ast>) -> Option<Type> {
        match self.infer_expression_type(expr)? {
            Type::Result(ok, _) => Some(*ok),
            Type::Option(inner) => Some(*inner),
            _ => None,
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The type a struct literal builds (`User { .. }`: `User`), for a struct this file declares without type
    /// parameters: the element type of an unannotated list of such literals (`let users = [User { .. }]`).
    pub(in crate::codegen::rust) fn struct_literal_type(&self, e: &Expression) -> Option<Type> {
        let Expression::StructLiteral { name, .. } = e else { return None };
        let declared = self.struct_field_types.contains_key(name.as_str()) && self.user_declared_struct_names.contains(name.as_str());
        (declared && !self.generic_user_struct_names.contains(name.as_str())).then(|| Type::Custom(name.clone()))
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// A method of a text that the core surface declares to return a view of it (`o.text.trim()`: `&str`).
    fn is_declared_text_view(&self, e: &Expression) -> bool {
        let Expression::MethodCall { object, method, .. } = e else { return false };
        let text = Type::String;
        let views = |m: &str| {
            self.core_surface().method_signature(&text, m, &[]).and_then(|s| s.ret).is_some_and(|r| matches!(r, Type::Reference(t) if crate::codegen::rust::types::is_windjammer_text_type(&t)))
        };
        views(method)
            && (self.is_declared_text_view(object)
                || self.infer_expression_type(object).is_some_and(|t| {
                    crate::codegen::rust::types::is_windjammer_text_type(crate::codegen::rust::collection_detection::peel_type_reference(&t))
                }))
    }

    /// `text[a..b]` on a `string` (the desugared slice form) or a declared view of it (`text.trim()`): a borrowed
    /// `&str` in Rust.
    pub(in crate::codegen::rust) fn is_text_slice_expr(&self, e: &Expression) -> bool {
        let Expression::MethodCall { object, .. } = e else { return false };
        if self.is_declared_text_view(e) {
            return true;
        }
        // a form whose declared result is an owned `string` (`s.substring(a, b)`) is lowered to an owned value already
        let declared_owned = self.infer_expression_type(e).is_some_and(|t| !matches!(t, Type::Reference(_)) && crate::codegen::rust::types::is_windjammer_text_type(&t));
        !declared_owned
            && Self::let_value_borrows_text(e)
            && self.infer_expression_type(object).is_some_and(|t| {
                crate::codegen::rust::types::is_windjammer_text_type(crate::codegen::rust::collection_detection::peel_type_reference(&t))
            })
    }
}
