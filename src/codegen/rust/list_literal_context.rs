//! ADR-0014: a list literal `[a, b]` is a growable list (`Vec`) unless the place is a fixed array.

use crate::parser::{Expression, Statement, Type};

use super::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    /// `if c { [a, b] } else { [c, d] }` (every arm's tail is a list literal): the arms are lists too.
    fn if_arms_yield_list_literals(value: &Expression<'ast>) -> bool {
        fn tail_is_list(block: &[&Statement<'_>]) -> bool {
            matches!(
                block.last(),
                Some(Statement::Expression { expr: Expression::Array { .. }, .. })
            )
        }
        let Expression::Block { statements, .. } = value else { return false };
        let [Statement::If { then_block, else_block: Some(else_block), .. }] = statements.as_slice() else {
            return false;
        };
        tail_is_list(then_block) && tail_is_list(else_block)
    }

    /// Addresses (element slices) of the list literals in return position of `body`: the tail
    /// expression, `return` values, and the tails of `if`/`match` arms and blocks in those positions.
    /// Closures have their own return position and are not entered.
    pub(in crate::codegen::rust) fn collect_return_position_lists(
        body: &[&Statement<'_>],
        return_type: &Type,
    ) -> std::collections::HashSet<usize> {
        Self::collect_tail_lists(Err(body), return_type)
    }

    /// Addresses of the list literals in value position of `value` bound to a place declared `declared`
    /// (`let evs: Vec<Event> = match k { "a" => { if c { [x] } else { [y] } } .. }`): the same tail
    /// positions as a return value.
    pub(in crate::codegen::rust) fn collect_value_position_lists(
        value: &Expression<'_>,
        declared: &Type,
    ) -> std::collections::HashSet<usize> {
        Self::collect_tail_lists(Ok(value), declared)
    }

    fn collect_tail_lists(
        root: Result<&Expression<'_>, &[&Statement<'_>]>,
        return_type: &Type,
    ) -> std::collections::HashSet<usize> {
        type Out = std::collections::HashSet<usize>;
        fn stmts(list: &[&Statement<'_>], tail: bool, ret: &Type, out: &mut Out) {
            for (i, st) in list.iter().enumerate() {
                let last = tail && i + 1 == list.len();
                match st {
                    Statement::Return { value: Some(e), .. } => expr(e, true, ret, out),
                    // `let t = match f(x) { None => { return [e] } .. }`: a `return` in the initializer returns the function's value
                    Statement::Let { value, .. } => expr(value, false, ret, out),
                    Statement::Expression { expr: e, .. } => expr(e, last, ret, out),
                    Statement::If { then_block, else_block, .. } => {
                        stmts(then_block, last, ret, out);
                        if let Some(b) = else_block {
                            stmts(b, last, ret, out);
                        }
                    }
                    Statement::Match { arms, .. } => {
                        for a in arms {
                            expr(a.body, last, ret, out);
                        }
                    }
                    Statement::For { body, .. }
                    | Statement::While { body, .. }
                    | Statement::Loop { body, .. } => stmts(body, false, ret, out),
                    _ => {}
                }
            }
        }
        fn expr(e: &Expression<'_>, tail: bool, ret: &Type, out: &mut Out) {
            match e {
                Expression::Array { elements, .. } if tail && !elements.is_empty() => {
                    out.insert(elements.as_ptr() as usize);
                }
                Expression::MacroInvocation { is_repeat: false, args, .. }
                    if tail
                        && !args.is_empty()
                        && crate::codegen::rust::call_site_borrow::expression_is_vec_macro_literal(e) =>
                {
                    out.insert(args.as_ptr() as usize);
                }
                Expression::Block { statements, .. } => stmts(statements, tail, ret, out),
                // `([values], shape)` returned as `(Vec<Vec<f64>>, Vec<usize>)`: each slot declared a list takes one
                Expression::Tuple { elements, .. } if tail => {
                    if let Type::Tuple(slots) = ret {
                        for (el, slot) in elements.iter().zip(slots) {
                            if CodeGenerator::holds_list(slot) {
                                expr(el, tail, slot, out);
                            }
                        }
                    }
                }
                // `Ok([1])` / `Some([1])` returned from a `Result<Vec<_>, _>` / `Option<Vec<_>>` function
                Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. }
                    if matches!(name.as_str(), "Ok" | "Some" | "Err") && arguments.len() == 1 =>
                {
                    let payload = match ret {
                        Type::Result(ok, _) => ok.as_ref(),
                        Type::Option(inner) => inner.as_ref(),
                        other => other,
                    };
                    expr(arguments[0].1, tail, payload, out)
                }
                _ => {}
            }
        }
        let mut out = std::collections::HashSet::new();
        match root {
            Ok(value) => expr(value, true, return_type, &mut out),
            Err(body) => stmts(body, true, return_type, &mut out),
        }
        out
    }

    /// The type is a `Vec`, or a `Result` / `Option` holding one (`Ok([1])` is then a list too).
    pub(in crate::codegen::rust) fn holds_list(t: &Type) -> bool {
        match t {
            Type::Result(ok, _) => Self::holds_list(ok),
            Type::Option(inner) => Self::holds_list(inner),
            Type::Tuple(slots) => slots.iter().any(Self::holds_list),
            other => crate::type_classification::type_is_vec_container(other),
        }
    }

    /// Should list literals in `value` be generated as `Vec`s? `declared` is the annotated type, if any.
    pub(in crate::codegen::rust) fn list_literal_wanted(value: &Expression<'ast>, declared: Option<&Type>) -> bool {
        let wrapped = matches!(value, Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. }
            if matches!(name.as_str(), "Ok" | "Some" | "Err") && matches!(arguments.first(), Some((_, Expression::Array { .. }))))
            && declared.is_some_and(Self::holds_list);
        wrapped
            || (matches!(value, Expression::Array { .. }) || Self::if_arms_yield_list_literals(value))
                && declared.is_none_or(crate::type_classification::type_is_vec_container)
    }

    /// `let x: T = value`: whether `value` itself is a list literal, and records the list literals in its tail
    /// positions (`if`/`match`/block arms) when `T` is declared a `Vec`.
    pub(in crate::codegen::rust) fn list_context_for_let(&mut self, value: &Expression<'ast>, declared: Option<&Type>) -> bool {
        if let Some(declared) = declared.filter(|t| Self::holds_list(t)) {
            let tails = Self::collect_value_position_lists(value, declared);
            self.idiom.declared_let_list_literals.extend(tails);
        }
        Self::list_literal_wanted(value, declared)
    }

    /// `x ?? [a]` / `x.unwrap_or_else(|| [a])` on an `Option<Vec<T>>` / `Result<Vec<T>, E>`: the closure returns the
    /// payload type, so the list literals in its value position are `Vec`s (never fixed arrays).
    pub(in crate::codegen::rust) fn record_default_closure_lists(&mut self, method: &str, arg: &Expression<'ast>, recv: Option<&Type>) {
        let Expression::Closure { body, .. } = arg else { return };
        let receiver = match recv {
            Some(Type::Reference(inner)) => inner.as_ref(),
            Some(other) => other,
            None => return,
        };
        let payload = match receiver {
            Type::Option(inner) => inner.as_ref(),
            Type::Result(ok, _) => ok.as_ref(),
            _ => return,
        };
        // The declaration decides which method takes a closure that yields the payload (`unwrap_or_else(f: fn() -> T) -> T`).
        let yields_payload = self.core_surface().method_signature(receiver, method, &[]).is_some_and(|sig| {
            matches!(sig.params.first(), Some(Type::FunctionPointer { return_type: Some(r), .. }) if r.as_ref() == payload)
                && sig.ret.as_ref() == Some(payload)
        });
        if !yields_payload {
            return;
        }
        if Self::holds_list(payload) {
            let tails = Self::collect_value_position_lists(body, payload);
            self.idiom.declared_let_list_literals.extend(tails);
        }
    }

    /// The type of an item of a list literal. A list in a list has its own length, so it is a `Vec`.
    pub(in crate::codegen::rust) fn list_item_type(&self, item: &Expression) -> Option<Type> {
        match (self.infer_expression_type(item).or_else(|| self.struct_literal_type(item))?, item) {
            (Type::Array(inner, _), Expression::Array { .. }) => Some(Type::Vec(inner)),
            (ty, _) => Some(ty),
        }
    }

    /// `for row in [[1], [2, 3]]`, `[("a", [1]), ("b", [2, 3])].len()`: the outer list is only read here and stays in
    /// place, but each list in it is a value of its own, of its own length.
    pub(in crate::codegen::rust) fn generate_walked_list(&mut self, value: &Expression<'ast>) -> String {
        fn inside(e: &Expression<'_>, out: &mut std::collections::HashSet<usize>) {
            match e {
                Expression::Array { elements, .. } if !elements.is_empty() => {
                    out.insert(elements.as_ptr() as usize);
                }
                Expression::Tuple { elements, .. } => elements.iter().for_each(|e| inside(e, out)),
                Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. }
                    if crate::type_classification::is_language_level_payload_call_name(name) =>
                {
                    arguments.iter().for_each(|(_, a)| inside(a, out));
                }
                _ => {}
            }
        }
        if let Expression::Array { elements, .. } = value {
            elements.iter().for_each(|e| inside(e, &mut self.idiom.declared_let_list_literals));
        }
        self.generate_expression(value)
    }

    /// Generate `value` assigned to a place of type `target`: list literals are `Vec`s unless the place is a fixed array.
    pub(in crate::codegen::rust) fn generate_with_list_context(&mut self, value: &Expression<'ast>, target: Option<&Type>) -> String {
        let prev = self.array_literal_as_list;
        self.array_literal_as_list = matches!(value, Expression::Array { .. }) && !matches!(target, Some(Type::Array(..)));
        let prev_slots = std::mem::replace(&mut self.idiom.list_elem_tuple_slots, target.and_then(Self::list_element_tuple_slots));
        let s = self.generate_expression(value);
        self.idiom.list_elem_tuple_slots = prev_slots;
        self.array_literal_as_list = prev;
        s
    }

    /// Slot types of the tuples a list type holds: `Vec<(string, int)>` (also under `Result` / `Option`) gives `[string, int]`.
    pub(in crate::codegen::rust) fn list_element_tuple_slots(list: &Type) -> Option<Vec<Type>> {
        // a body-inferred borrow makes the formal `&Vec<(..)>`: the literal still builds the list
        let list = match list {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        let list = match list {
            Type::Result(ok, _) => ok.as_ref(),
            Type::Option(inner) => inner.as_ref(),
            other => other,
        };
        let elem = match list {
            Type::Vec(elem) => elem.as_ref(),
            Type::Parameterized(_, args) if crate::type_classification::type_is_vec_container(list) => args.first()?,
            _ => return None,
        };
        match elem {
            Type::Tuple(slots) => Some(slots.clone()),
            _ => None,
        }
    }

    /// Tuple slots for a list literal that is a call argument (the formal's `Vec<(..)>`) or in return position.
    pub(in crate::codegen::rust) fn return_or_argument_element_tuple_slots(&self, elements: &[&Expression<'ast>]) -> Option<Vec<Type>> {
        if let Some(slots) = self.call_arg_expected_type.as_ref().and_then(Self::list_element_tuple_slots) {
            return Some(slots);
        }
        if !self.idiom.return_position_list_literals.contains(&(elements.as_ptr() as usize)) {
            return None;
        }
        self.current_function_return_type.as_ref().and_then(Self::list_element_tuple_slots)
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// A value stored into a struct field of declared type `field_type`: a `usize` into a declared int is converted,
    /// and a local bound to a list literal (a `Vec`, ADR-0014) stored into a fixed-array field (`sh: [f32; 9]`) becomes
    /// that array (`.try_into().unwrap()`: the literal's length is the array's).
    pub(in crate::codegen::rust) fn convert_into_declared_field(&self, expr_str: &mut String, expr: &Expression<'ast>, field_type: &Type) {
        self.convert_usize_into_declared_int(expr_str, expr, field_type);
        if let (Type::Array(..), Expression::Identifier { name, .. }) = (field_type, expr) {
            if self.clone_facts.list_literal_locals.contains(name) && !expr_str.ends_with(".try_into().unwrap()") {
                expr_str.push_str(".try_into().unwrap()");
            }
        }
    }
}
