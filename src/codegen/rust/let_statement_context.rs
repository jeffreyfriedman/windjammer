//! Per-`let` codegen context: facts about the bound value that later passes need.

use crate::ir::stdlib_tables::ITERATOR;
use crate::parser::*;

use super::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    pub(in crate::codegen::rust) fn generate_let_statement_with_context(
        &mut self,
        pattern: &Pattern<'ast>,
        mutable: bool,
        type_: &Option<Type>,
        value: &'ast Expression<'ast>,
        location: &Option<crate::source_map::Location>,
    ) -> String {
        // ADR-0014: `let xs = [..]` holds a `Vec`, not a Copy array (CLONE-USE-AFTER-MOVE needs this).
        if let (true, Pattern::Identifier(n) | Pattern::MutBinding(n)) = (self.array_literal_as_list, pattern) {
            self.clone_facts.list_literal_locals.insert(n.clone());
        }
        // A let-bound closure that never leaves the function borrows its captures.
        self.idiom.next_closure_borrows_captures = matches!(value, Expression::Closure { .. })
            && matches!(pattern, Pattern::Identifier(n) | Pattern::MutBinding(n)
                if self.idiom.non_escaping_closure_names.contains(n));
        if let (Pattern::Identifier(n) | Pattern::MutBinding(n), Expression::MethodCall { method, .. }) =
            (pattern, value)
        {
            if matches!(method.as_str(), "lines" | "split" | "split_whitespace") {
                self.idiom.text_iterator_locals.insert(n.clone());
            }
        }
        if let (Pattern::Identifier(n) | Pattern::MutBinding(n), true) = (pattern, Self::is_text_slice_option(value)) {
            self.idiom.text_option_locals.insert(n.clone());
        }
        // `let rows: Vec<(string, int)> = [("a", 1)]`: the annotation gives each tuple its slot types
        let slots = type_.as_ref().filter(|_| matches!(value, Expression::Array { .. })).and_then(Self::list_element_tuple_slots);
        let outer_slots = std::mem::replace(&mut self.idiom.list_elem_tuple_slots, slots);
        self.idiom.binding_value_depth += 1;
        let kept = match (pattern, type_) {
            (Pattern::Identifier(n) | Pattern::MutBinding(n), None) => self.receiver_kept_alive(value).map(|r| (std::ptr::from_ref(r) as usize, format!("__{n}_source"), None)),
            _ => None,
        };
        let outer_kept = std::mem::replace(&mut self.idiom.kept_receiver, kept);
        let mut out = self.generate_let_statement(pattern, mutable, type_, value, location);
        if let Some((_, name, Some(receiver))) = std::mem::replace(&mut self.idiom.kept_receiver, outer_kept) {
            out = format!("{}let {name} = {receiver};\n{out}", self.indent());
        }
        self.idiom.binding_value_depth -= 1;
        self.idiom.list_elem_tuple_slots = outer_slots;
        self.idiom.next_closure_borrows_captures = false;
        out
    }

    /// The part of `value` that must outlive a `let` of it: `line.to_lowercase()` in `let word = line.to_lowercase().trim()`.
    /// `trim` borrows from a value nothing else holds, and Rust drops that value at the end of the statement. A method
    /// borrows from its receiver when its declaration returns a reference or an iterator (`std/rust_core.wji`).
    fn receiver_kept_alive(&self, value: &'ast Expression<'ast>) -> Option<&'ast Expression<'ast>> {
        let bound = self.infer_expression_type(value);
        let owns_itself = |t: &Type| !borrows(t) && (self.is_type_copy(t) || super::types::is_windjammer_text_type(t));
        if bound.as_ref().is_some_and(owns_itself) {
            return None;
        }
        let mut call = value;
        while let Expression::MethodCall { object, method, .. } = call {
            let held = match &**object {
                // a view of a view (`s.trim().split(",")`) needs what the inner one borrows from
                Expression::MethodCall { object: inner, method: view, .. } => self.method_borrows_its_receiver(inner, view),
                Expression::Call { .. } | Expression::MacroInvocation { .. } => false,
                _ => true,
            };
            if !held && self.method_borrows_its_receiver(object, method) {
                return Some(object);
            }
            call = object;
        }
        None
    }

    fn method_borrows_its_receiver(&self, receiver: &Expression<'ast>, method: &str) -> bool {
        self.infer_expression_type(receiver)
            .filter(|t| !matches!(t, Type::Reference(_)))
            .and_then(|t| crate::ir::stdlib_tables::surface_type_name(&t))
            .filter(|name| *name != ITERATOR)
            .and_then(|name| self.core_surface().declared(name, method))
            .and_then(|(_, _, _, ret)| ret)
            .is_some_and(|ret| borrows(&ret))
    }

    /// The name that stands for `expr` when it is the receiver a `let` binds ahead of itself; its Rust is kept for that.
    pub(in crate::codegen::rust) fn take_kept_receiver(&mut self, expr: &Expression<'ast>) -> Option<String> {
        let at = std::ptr::from_ref(expr) as usize;
        let (_, name, _) = self.idiom.kept_receiver.take_if(|(node, _, text)| *node == at && text.is_none())?;
        let text = self.generate_expression(expr);
        self.idiom.kept_receiver = Some((at, name.clone(), Some(text)));
        Some(name)
    }

    /// `let Some(v) = o else { .. };`: the generated `let` gets its diverging `else` block.
    pub(in crate::codegen::rust) fn append_let_else(
        &mut self,
        generated: String,
        stmt: &Statement<'ast>,
    ) -> String {
        let Statement::Let { else_block: Some(else_stmts), .. } = stmt else {
            return generated;
        };
        let mut out = generated.trim_end().trim_end_matches(';').to_string();
        out.push_str(" else {\n");
        self.indent_level += 1;
        // The else block must diverge: a trailing `return x` is never a tail value here.
        let was_in_fn_body = std::mem::replace(&mut self.in_function_body, false);
        out.push_str(&self.generate_block(else_stmts));
        self.in_function_body = was_in_fn_body;
        self.indent_level -= 1;
        out.push_str(&self.indent());
        out.push_str("};\n");
        out
    }

    /// The pattern of a `let`. A tuple destructure (`let (c, k) = p`) binds each part with the type of the
    /// value's element; a part is `mut` only when the source says so (`let (mut c, k) = p`, ADR-0002).
    pub(in crate::codegen::rust) fn generate_let_pattern(&mut self, pattern: &Pattern<'ast>, value: &Expression<'ast>) -> String {
        let Pattern::Tuple(parts) = pattern else {
            return self.generate_pattern(pattern);
        };
        if let Some(Type::Tuple(types)) = self.infer_expression_type(value) {
            for (part, ty) in parts.iter().zip(types) {
                if let Pattern::Identifier(n) = part {
                    self.local_var_types.insert(n.clone(), ty);
                }
            }
        }
        // the pattern's own `mut`s, never inferred for a local (ADR-0002)
        self.generate_pattern(&Pattern::Tuple(parts.to_vec()))
    }

    /// A non-Copy field bound out of a borrowed root (`let a = r.who.name` with `r: &Req`) cannot move: it is
    /// cloned. True when the root is behind a reference (whatever the field's type), so callers stop there.
    pub(in crate::codegen::rust) fn clone_field_of_borrowed_root(&self, value: &Expression<'ast>, value_str: &mut String) -> bool {
        if !self.field_access_root_is_behind_reference(value) {
            return false;
        }
        let ty = self.infer_expression_type(value);
        let bare = ty.as_ref().map(|t| match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        });
        if bare.is_some_and(|t| !self.is_type_copy(t)) && !value_str.ends_with(".clone()") && !value_str.starts_with('&') {
            *value_str = format!("{value_str}.clone()");
        }
        true
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// An assignment statement; its value's block tails are the assigned value (see `binding_value_depth`).
    pub(in crate::codegen::rust) fn generate_assignment_with_context(
        &mut self,
        target: &'ast Expression<'ast>,
        value: &'ast Expression<'ast>,
        compound_op: &Option<crate::parser::ast::CompoundOp>,
    ) -> String {
        self.idiom.binding_value_depth += 1;
        // The target already has a type, so an empty collection assigned to it needs no turbofish (`cur = Vec::new()`
        // for a `Vec<u8>` local must not take the function's `Vec<string>` return element).
        let prev_turbofish = std::mem::replace(&mut self.suppress_collection_turbofish, true);
        let out = self.generate_assignment_statement(target, value, compound_op);
        self.suppress_collection_turbofish = prev_turbofish;
        self.idiom.binding_value_depth -= 1;
        out
    }

    /// The initializer and the local's type are decided together: a read-only element binding
    /// (`let row = grid[0]` used for reads) borrows the slot (`&grid[0]`), so the local is a reference and the
    /// value-type ascription inferred for it (`: Vec<i64>`) is dropped (WJ0003 / E0308 expected `Vec<i64>`, found
    /// `&Vec<i64>`). `ascribed`: an inferred ascription was written at `ascription_start`. Pushes the value.
    pub(in crate::codegen::rust) fn push_let_value(output: &mut String, ascription_start: usize, ascribed: bool, value: &Expression<'ast>, value_str: &str) {
        if ascribed && matches!(value, Expression::Index { .. }) && value_str.starts_with('&') && !value_str.starts_with("&mut ") {
            output.truncate(ascription_start);
            output.push_str(" = ");
        }
        output.push_str(value_str);
    }
}

/// Whether a declared result is read through what the method was called on.
fn borrows(t: &Type) -> bool {
    match t {
        Type::Reference(_) => true,
        Type::Option(inner) => borrows(inner),
        Type::Parameterized(name, _) => name == ITERATOR,
        _ => false,
    }
}
