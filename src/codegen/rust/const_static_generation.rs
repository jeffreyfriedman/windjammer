//! Const and static statement code generation.

use crate::parser::*;

use super::{expression_helpers, CodeGenerator};

impl<'ast> CodeGenerator<'ast> {
    fn const_initializer(&mut self, value: &'ast Expression<'ast>) -> String {
        self.in_const_initializer = true;
        let code = self.generate_expression(value);
        self.in_const_initializer = false;
        code
    }

    pub(in crate::codegen::rust) fn generate_const_statement(
        &mut self,
        name: &str,
        type_: &Type,
        value: &'ast Expression<'ast>,
    ) -> String {
        let mut output = self.indent();

        let rust_type = if matches!(type_, Type::String)
            && matches!(
                value,
                Expression::Literal {
                    value: Literal::String(_),
                    ..
                }
            ) {
            "&'static str".to_string()
        } else {
            self.type_to_rust(type_)
        };

        output.push_str(&format!(
            "const {}: {} = {};\n",
            name,
            rust_type,
            self.const_initializer(value)
        ));
        output
    }

    pub(in crate::codegen::rust) fn generate_static_statement(
        &mut self,
        name: &str,
        mutable: bool,
        type_: &Type,
        value: &'ast Expression<'ast>,
    ) -> String {
        let mut output = self.indent();
        if mutable {
            output.push_str(&format!(
                "static mut {}: {} = {};\n",
                name,
                self.type_to_rust(type_),
                self.const_initializer(value)
            ));
        } else {
            output.push_str(&format!(
                "static {}: {} = {};\n",
                name,
                self.type_to_rust(type_),
                self.const_initializer(value)
            ));
        }
        output
    }

    /// A module-level `const`/`static` declaration line (top level or inside an inline `mod`).
    pub(in crate::codegen::rust) fn generate_const_or_static_item(&mut self, item: &Item<'ast>) -> String {
        match item {
            Item::Const { name, is_pub, type_, value, .. } => {
                let pub_prefix = if *is_pub { "pub " } else { "" };
                // string constants are `&'static str`, not `String`
                if matches!(type_, Type::String) && crate::type_inference::computed_consts::is_fixed_text(value) {
                    return format!("{pub_prefix}const {name}: &'static str = {};\n", self.generate_expression(value));
                }
                let rust_type = self.type_to_rust(type_);
                let built_once = self.const_type_is_built_once(type_) || self.computed_consts.contains(name);
                self.in_const_initializer = !built_once;
                let init = self.typed_initializer(type_, value);
                self.in_const_initializer = false;
                if built_once {
                    return format!("{pub_prefix}static {name}: std::sync::LazyLock<{rust_type}> = std::sync::LazyLock::new(|| {init});\n");
                }
                format!("{pub_prefix}const {name}: {rust_type} = {init};\n")
            }
            Item::Static { name, mutable, type_, value, .. } => {
                let ty = self.type_to_rust(type_);
                let built_once = !mutable && (self.const_type_is_built_once(type_) || self.computed_consts.contains(name));
                self.in_const_initializer = !built_once;
                let v = self.typed_initializer(type_, value);
                self.in_const_initializer = false;
                if *mutable {
                    format!("static mut {name}: {ty} = {v};\n")
                } else if built_once {
                    format!("static {name}: std::sync::LazyLock<{ty}> = std::sync::LazyLock::new(|| {v});\n")
                } else {
                    // a compile-time evaluable static is promoted to `const`
                    let keyword = if expression_helpers::is_const_evaluable(value) { "const" } else { "static" };
                    format!("{keyword} {name}: {ty} = {v};\n")
                }
            }
            _ => String::new(),
        }
    }

    /// `value` as the initializer of a place declared with `type_`: what `let init: T = value` writes after the `=`, so
    /// a list, a text or a number takes the declared type the same way in both.
    fn typed_initializer(&mut self, type_: &Type, value: &'ast Expression<'ast>) -> String {
        // the initializer yields a `T`, as the body of a function that returns `T` does
        let outer_return = self.current_function_return_type.replace(type_.clone());
        let binding = self.generate_statement_impl(&Statement::Let {
            pattern: Pattern::Identifier("init".to_string()),
            mutable: false,
            type_: Some(type_.clone()),
            value,
            else_block: None,
            location: None,
        });
        self.current_function_return_type = outer_return;
        let (_, init) = binding.split_once(" = ").unwrap_or(("", &binding));
        init.trim_end().trim_end_matches(';').to_string()
    }

    /// Whether a `const` of this type owns heap memory (a list, a map, a text inside another value). Rust can't build
    /// one at compile time, so it is a `static` filled at the first use, and each use that needs its own value copies it.
    /// A text constant is a `&'static str` when its value is fixed text. `computed_consts` names the others, and the constants
    /// of any type whose value a call computes.
    fn const_type_is_built_once(&self, type_: &Type) -> bool {
        !crate::codegen::rust::types::is_windjammer_text_type(type_) && !self.is_type_copy(type_)
    }

    /// The declared type of the module constant `name` (`LIMIT`, `rules::LIMIT`) names, unless a local or an enum's
    /// variant has the name.
    pub(in crate::codegen::rust) fn named_module_const_type(&self, name: &str) -> Option<&Type> {
        if self.identifier_is_local_binding(name) || self.enum_variant_types.contains_key(name) {
            return None;
        }
        let Some((owner, leaf)) = name.rsplit_once("::") else { return self.module_const_types.get(name) };
        let owner = owner.rsplit("::").next().unwrap_or(owner);
        self.module_const_types.get(&format!("{owner}::{leaf}"))
    }

    /// Whether `name` is a module constant that [`Self::const_type_is_built_once`] makes a `static`.
    pub(in crate::codegen::rust) fn names_const_built_once(&self, name: &str) -> bool {
        let key = crate::type_inference::computed_consts::two_last_segments(name);
        self.named_module_const_type(name).is_some_and(|t| self.const_type_is_built_once(t) || self.computed_consts.contains(key))
    }

    /// A use of such a constant: the place itself where it is only read through (a receiver, an index, a loop, a
    /// comparison), a copy of its value everywhere else.
    pub(in crate::codegen::rust) fn const_built_once_use(&self, path: &str) -> String {
        let copies_itself = self.named_module_const_type(path).is_some_and(|t| self.is_type_copy(t));
        if self.in_field_access_object || self.in_borrow_context || copies_itself {
            format!("(*{path})")
        } else {
            format!("(*{path}).clone()")
        }
    }

    /// Arguments passed by value: a constant built once (or a field of one) that a call-site pass left as the bare place
    /// is copied, since a `static` can't be moved out of.
    pub(in crate::codegen::rust) fn copy_const_args(&self, arguments: &[(Option<String>, &'ast Expression<'ast>)], args: &mut [String]) {
        for ((_, arg), generated) in arguments.iter().zip(args) {
            let is_place = matches!(arg, Expression::Identifier { .. } | Expression::FieldAccess { .. });
            if is_place
                && generated.starts_with("(*")
                && !generated.ends_with(".clone()")
                && self.extract_root_identifier(arg).is_some_and(|root| self.names_const_built_once(&root))
                && !self.infer_expression_type(arg).is_some_and(|t| self.is_type_copy(&t))
            {
                generated.push_str(".clone()");
            }
        }
    }

    /// `copy_const_args` over a method call's finished arguments.
    pub(in crate::codegen::rust) fn with_const_args_copied(&self, arguments: &[(Option<String>, &'ast Expression<'ast>)], mut args: Vec<String>) -> Vec<String> {
        self.copy_const_args(arguments, &mut args);
        args
    }

    /// `iterable` is such a constant: a loop reads it in place, since its elements can't be moved out of a `static`.
    pub(in crate::codegen::rust) fn is_const_built_once(&self, iterable: &Expression<'ast>) -> bool {
        matches!(iterable, Expression::Identifier { name, .. } if self.names_const_built_once(name))
    }

    /// `generated` as an operand of a comparison: `LIST == xs` reads such a constant in place.
    pub(in crate::codegen::rust) fn compared_const_in_place(&self, operand: &Expression<'ast>, generated: String) -> String {
        match (operand, generated.strip_suffix(".clone()")) {
            (Expression::Identifier { name, .. }, Some(place)) if self.names_const_built_once(name) => place.to_string(),
            _ => generated,
        }
    }
}
