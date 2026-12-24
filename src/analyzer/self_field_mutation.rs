//! Statement- and expression-level detection of mutations to `self` fields.
use std::collections::HashSet;

use crate::parser::*;

use super::Analyzer;
impl<'ast> Analyzer<'ast> {
    pub(crate) fn statement_modifies_self_fields(
        &self,
        stmt: &Statement,
        registry: Option<&super::SignatureRegistry>,
        visited: &mut HashSet<String>,
    ) -> bool {
        if !super::RecursionDepths::enter(&self.recursion_depths.self_field_stmt) {
            return false;
        }
        let result = match stmt {
            Statement::Assignment { target, .. } => {
                self.expression_is_self_field_access(target)
                    || self.expression_is_self_field_index_access(target)
            }
            Statement::Expression { expr, .. } => {
                self.expression_mutates_self_fields(expr, registry, visited)
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                // THE WINDJAMMER WAY: Check condition for mutations!
                self.expression_mutates_self_fields(condition, registry, visited)
                    || then_block
                        .iter()
                        .any(|s| self.statement_modifies_self_fields(s, registry, visited))
                    || else_block.as_ref().is_some_and(|block| {
                        block
                            .iter()
                            .any(|s| self.statement_modifies_self_fields(s, registry, visited))
                    })
            }
            Statement::While { condition, body, .. } => {
                self.expression_mutates_self_fields(condition, registry, visited)
                    || body.iter().any(|s| self.statement_modifies_self_fields(s, registry, visited))
            }
            Statement::Loop { body, .. } => body.iter().any(|s| self.statement_modifies_self_fields(s, registry, visited)),
            Statement::For {
                pattern,
                iterable,
                body,
                ..
            } => {
                // THE WINDJAMMER WAY: Check BOTH the iterable AND the body!
                self.expression_mutates_self_fields(iterable, registry, visited)
                    || self.for_loop_body_mutates_element_of_self_iterable(pattern, iterable, body)
                    || body
                        .iter()
                        .any(|s| self.statement_modifies_self_fields(s, registry, visited))
            }
            Statement::Match { value, arms, .. } => {
                // THE WINDJAMMER WAY: Check match value for mutations!
                self.expression_mutates_self_fields(value, registry, visited)
                    || arms.iter().any(|arm| {
                        self.expression_contains_self_field_mutations(arm.body, registry, visited)
                    })
            }
            Statement::Return { value, .. } => value
                .as_ref()
                .is_some_and(|expr| self.expression_mutates_self_fields(expr, registry, visited)),
            Statement::Let { value, .. } => {
                self.expression_mutates_self_fields(value, registry, visited)
            }
            _ => false,
        };
        super::RecursionDepths::leave(&self.recursion_depths.self_field_stmt);
        result
    }

    /// Check if an expression contains self field mutations (for match arms and blocks)
    pub(crate) fn expression_contains_self_field_mutations(
        &self,
        expr: &Expression,
        registry: Option<&super::SignatureRegistry>,
        visited: &mut HashSet<String>,
    ) -> bool {
        match expr {
            Expression::Block { statements, .. } => statements
                .iter()
                .any(|s| self.statement_modifies_self_fields(s, registry, visited)),
            Expression::MethodCall { .. } => {
                self.expression_mutates_self_fields(expr, registry, visited)
            }
            _ => false,
        }
    }

    /// Check if expression is a self field access (self.field)
    pub(super) fn expression_is_self_field_access(&self, expr: &Expression) -> bool {
        match expr {
            Expression::FieldAccess { object, .. } => {
                match &**object {
                    Expression::Identifier { name, .. } if name == "self" => true,
                    Expression::FieldAccess { .. } => self.expression_is_self_field_access(object),
                    // CRITICAL FIX: Handle index expressions like self.children[i].field
                    Expression::Index { .. } => self.expression_is_self_field_index_access(object),
                    _ => false,
                }
            }
            // Handle self.slots[i] — Index wrapping a self field access
            Expression::Index { object, .. } => {
                self.expression_is_self_field_access(object)
                    || self.expression_is_self_field_index_access(object)
            }
            _ => false,
        }
    }

    /// Check if expression is an index access on a self field (self.field[index] or self.field[i][j])
    pub(crate) fn expression_is_self_field_index_access(&self, expr: &Expression) -> bool {
        match expr {
            Expression::Index { object, .. } => {
                self.expression_is_self_field_access(object)
                    || self.expression_is_self_field_index_access(object)
            }
            _ => false,
        }
    }

    /// Check if expression mutates self fields
    pub(crate) fn expression_mutates_self_fields(
        &self,
        expr: &Expression,
        registry: Option<&super::SignatureRegistry>,
        visited: &mut HashSet<String>,
    ) -> bool {
        if !super::RecursionDepths::enter(&self.recursion_depths.self_field_expr) {
            return false;
        }
        let result = self.expression_mutates_self_fields_inner(expr, registry, visited);
        super::RecursionDepths::leave(&self.recursion_depths.self_field_expr);
        result
    }

    pub(crate) fn expression_mutates_self_fields_inner(
        &self,
        expr: &Expression,
        registry: Option<&super::SignatureRegistry>,
        visited: &mut HashSet<String>,
    ) -> bool {
        if self.passes_self_field_as_edit(expr) {
            return true;
        }
        match expr {
            Expression::MethodCall { object, method, .. } => {
                // Signature lookup only when the receiver is `self` or traces to `self`.
                // Locals (`out.push(self.slot)`) must not inherit unqualified stdlib
                // mutating consensus for `push`/`insert`/….
                if let Expression::Identifier { name, .. } = &**object {
                    if name == "self" {
                        if let Some(reg) = registry {
                            let receiver_base = self
                                .self_impl_context
                                .as_ref()
                                .map(|ctx| ctx.impl_type_base.clone());
                            if super::stdlib_method_traits::method_call_mutates_receiver(
                                method,
                                receiver_base.as_deref(),
                                reg,
                            ) {
                                return true;
                            }
                        }
                        if let Some(impl_functions) = &self.current_impl_functions {
                            if let Some(called_func) = impl_functions.get(method) {
                                return self.function_modifies_self_fields_recursive(
                                    called_func,
                                    registry,
                                    visited,
                                );
                            }
                        }
                    }
                }

                if self.expression_is_self_field_mutating_method_call(
                    object, method, registry, visited,
                ) {
                    return true;
                }

                if self.expression_passes_self_field_to_mut_method_arg(expr, registry) {
                    return true;
                }

                false
            }
            Expression::Unary { op, operand, .. } => {
                if matches!(op, crate::parser::UnaryOp::MutRef) {
                    self.expression_is_self_field_access(operand)
                } else {
                    self.expression_mutates_self_fields(operand, registry, visited)
                }
            }
            Expression::Block { statements, .. } => statements
                .iter()
                .any(|s| self.statement_modifies_self_fields(s, registry, visited)),
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if let Some(reg) = registry {
                    if let Some(func_name) = self.extract_function_name(function) {
                        for (i, (_, arg)) in arguments.iter().enumerate() {
                            if self.expression_is_self_field_access(arg)
                                && self
                                    .function_call_argument_expects_mut_borrow(&func_name, i, reg)
                            {
                                return true;
                            }
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// A call or method call with an `edit self.<place>` argument writes a field of `self` (the marker is the
    /// contract: no signature lookup needed, the same in every module).
    fn passes_self_field_as_edit(&self, expr: &Expression) -> bool {
        let arguments = match expr {
            Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => {
                arguments
            }
            _ => return false,
        };
        arguments.iter().any(|(_, a)| {
            matches!(a, Expression::Unary { op: crate::parser::UnaryOp::MutRef, operand, .. } if self.expression_is_self_field_access(operand))
        })
    }

    fn function_call_argument_expects_mut_borrow(
        &self,
        func_name: &str,
        arg_idx: usize,
        reg: &super::SignatureRegistry,
    ) -> bool {
        let impl_ty = self
            .self_impl_context
            .as_ref()
            .map(|c| c.impl_type_base.as_str());
        super::stdlib_method_traits::callable_arg_expects_mut_borrow(
            func_name, impl_ty, arg_idx, true, reg,
        )
    }
}

#[cfg(test)]
mod local_push_does_not_mutate_self_tests {
    use crate::analyzer::{Analyzer, OwnershipMode};
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse_program(src: &str) -> crate::parser::Program<'static> {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        parser.parse().expect("parse")
    }

    #[test]
    fn local_vec_push_of_self_field_keeps_self_borrowed() {
        let src = r#"
pub struct MaterialPalette {
    pub slot: f32,
}

impl MaterialPalette {
    pub fn to_gpu_buffer(self) -> Vec<f32> {
        let mut out = Vec::new()
        out.push(self.slot)
        out
    }
}
"#;
        let program = parse_program(src);
        let mut analyzer = Analyzer::new();
        let (analyzed, _, _) = analyzer.analyze_program(&program).expect("analyze");
        let func = analyzed
            .iter()
            .find(|f| f.decl.name == "to_gpu_buffer")
            .expect("to_gpu_buffer");
        let mode = func
            .inferred_ownership
            .get("self")
            .copied()
            .expect("self ownership");
        assert_eq!(
            mode,
            OwnershipMode::Borrowed,
            "local Vec::push must not infer &mut self; got {mode:?}"
        );
    }

    #[test]
    fn ctor_arg_self_field_then_write_other_field_owns_self() {
        // `Vox::new(self.scene); self.grid = 1` must be owned `self`.
        let src = r#"
pub struct Scene {
    pub label: string,
}

pub struct Vox {
    pub scene: Scene,
}

impl Vox {
    pub fn new(scene: Scene) -> Vox {
        Vox { scene: scene }
    }
}

pub struct Demo {
    pub scene: Scene,
    pub grid: i32,
}

impl Demo {
    pub fn initialize(self) {
        let v = Vox::new(self.scene)
        self.grid = 1
    }
}
"#;
        let program = parse_program(src);
        let mut analyzer = Analyzer::new();
        let (analyzed, _, _) = analyzer.analyze_program(&program).expect("analyze");
        let func = analyzed
            .iter()
            .find(|f| f.decl.name == "initialize")
            .expect("initialize");
        let mode = func
            .inferred_ownership
            .get("self")
            .copied()
            .expect("self ownership");
        assert_eq!(
            mode,
            OwnershipMode::Owned,
            "initialize must own self to move scene; got {mode:?}"
        );
    }

    #[test]
    fn string_field_arg_plus_field_mut_method_keeps_mut_borrowed_self() {
        // P3.570: `created_note_reply(..., self.config.public_base_url)` +
        // `self.store.create(...)` must be `&mut self`, not owned `mut self`.
        let src = r#"
struct Config {
    public_base_url: string,
}

struct NoteStore {
    next_id: int,
}

impl NoteStore {
    fn create(self, title: string) -> string {
        self.next_id = self.next_id + 1
        title
    }
}

fn created_note_reply(title: string, base_url: string) -> string {
    base_url
}

struct NotesApp {
    store: NoteStore,
    config: Config,
}

impl NotesApp {
    fn dispatch(self, title: string) -> string {
        let t = self.store.create(title)
        created_note_reply(t, self.config.public_base_url)
    }
}
"#;
        let program = parse_program(src);
        let mut analyzer = Analyzer::new();
        let (analyzed, _, _) = analyzer.analyze_program(&program).expect("analyze");
        let func = analyzed
            .iter()
            .find(|f| f.decl.name == "dispatch")
            .expect("dispatch");
        let mode = func
            .inferred_ownership
            .get("self")
            .copied()
            .expect("self ownership");
        assert_eq!(
            mode,
            OwnershipMode::MutBorrowed,
            "P3.570: string field + store.create must be MutBorrowed; got {mode:?}"
        );
    }

    #[test]
    fn stored_string_and_value_set_formals_stay_owned() {
        // `set(name, value)` stores both into Binding / field assign.
        let src = r#"
pub enum Val {
    N(i32),
}

pub struct Binding {
    pub name: string,
    pub value: Val,
}

pub struct Scope {
    pub bindings: Vec<Binding>,
}

impl Scope {
    pub fn set(self, name: string, value: Val) {
        let mut i: usize = 0
        while i < self.bindings.len() {
            if self.bindings[i].name == name {
                self.bindings[i].value = value
                return
            }
            i = i + 1
        }
        self.bindings.push(Binding { name: name, value: value })
    }
}
"#;
        let program = parse_program(src);
        let mut analyzer = Analyzer::new();
        let (analyzed, _, _) = analyzer.analyze_program(&program).expect("analyze");
        let func = analyzed.iter().find(|f| f.decl.name == "set").expect("set");
        assert_eq!(
            func.inferred_ownership.get("name").copied(),
            Some(OwnershipMode::Owned),
            "stored name must stay Owned; got {:?}",
            func.inferred_ownership.get("name")
        );
        assert_eq!(
            func.inferred_ownership.get("value").copied(),
            Some(OwnershipMode::Owned),
            "stored value must stay Owned; got {:?}",
            func.inferred_ownership.get("value")
        );
    }
}
