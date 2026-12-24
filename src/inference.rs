// Trait Bound Inference Engine
//
// This module implements automatic inference of trait bounds for generic type parameters.
// Instead of requiring users to write `fn func<T: Display + Clone>(x: T)`, they can write
// `fn func<T>(x: T)` and the compiler will infer the bounds from usage.
//
// ## Algorithm
//
// 1. **Constraint Collection**: Walk the function body and collect trait requirements
//    - `println!("{}", x)` → requires Display
//    - `x.clone()` → requires Clone
//    - `x + y` → requires Add
//    - etc.
//
// 2. **Constraint Simplification**: Deduplicate and merge constraints per type parameter
//
// 3. **Code Generation**: Generate Rust with inferred bounds added to explicit bounds
//
// ## Example
//
// ```windjammer
// fn print_and_clone<T>(x: T) {
//     println!("{}", x)  // Requires Display
//     let y = x.clone()  // Requires Clone
// }
// ```
//
// Infers: `fn print_and_clone<T: Display + Clone>(x: T)`

use crate::parser::{BinaryOp, Expression, FunctionDecl, Item, Statement, TypeParam};
use std::collections::{HashMap, HashSet};

/// Collect inferred trait bounds for all functions and impl methods in a program.
///
/// This eliminates the duplicated loop pattern found in compilation_pipeline,
/// library_multipass, file_compilation_pipeline, ejector, and compiler_database.
pub fn collect_inferred_bounds(items: &[Item]) -> HashMap<String, InferredBounds> {
    let mut engine = InferenceEngine::new();
    let mut bounds_map = HashMap::new();
    for item in items {
        if let Item::Function { decl: func, .. } = item {
            let bounds = engine.infer_function_bounds(func);
            if !bounds.is_empty() {
                bounds_map.insert(func.name.clone(), bounds);
            }
        }
        if let Item::Impl { block, .. } = item {
            for func in &block.functions {
                let bounds = engine.infer_function_bounds(func);
                if !bounds.is_empty() {
                    bounds_map.insert(func.name.clone(), bounds);
                }
            }
        }
    }
    bounds_map
}

/// A trait constraint on a type parameter
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraitConstraint {
    /// The type parameter name (e.g., "T")
    pub type_param: String,
    /// The trait name (e.g., "Display", "Clone")
    pub trait_name: String,
}

/// Inferred trait bounds for a function
#[derive(Debug, Clone)]
pub struct InferredBounds {
    /// Map from type parameter name to set of trait names
    pub bounds: HashMap<String, HashSet<String>>,
}

impl InferredBounds {
    pub fn new() -> Self {
        InferredBounds {
            bounds: HashMap::new(),
        }
    }

    /// Add a constraint to the inferred bounds
    pub fn add_constraint(&mut self, type_param: String, trait_name: String) {
        self.bounds
            .entry(type_param)
            .or_default()
            .insert(trait_name);
    }

    /// Get sorted trait bounds for a type parameter
    pub fn get_bounds(&self, type_param: &str) -> Vec<String> {
        self.bounds
            .get(type_param)
            .map(|traits| {
                let mut sorted: Vec<_> = traits.iter().cloned().collect();
                sorted.sort();
                sorted
            })
            .unwrap_or_default()
    }

    /// Merge explicit bounds from the AST with inferred bounds
    pub fn merge_with_explicit(&self, type_params: &[TypeParam]) -> Vec<TypeParam> {
        type_params
            .iter()
            .map(|param| {
                let mut merged_bounds = param.bounds.clone();

                // Add inferred bounds that aren't already explicit
                if let Some(inferred) = self.bounds.get(&param.name) {
                    for trait_name in inferred {
                        // An explicit `Into<string>` already covers an inferred `Into`.
                        let covered = merged_bounds
                            .iter()
                            .any(|b| b.split('<').next() == Some(trait_name.as_str()));
                        if !covered && !merged_bounds.contains(trait_name) {
                            merged_bounds.push(trait_name.clone());
                        }
                    }
                }

                // Sort for stability
                merged_bounds.sort();

                TypeParam {
                    name: param.name.clone(),
                    bounds: merged_bounds,
                }
            })
            .collect()
    }

    /// Check if any bounds were inferred
    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }
}

impl Default for InferredBounds {
    fn default() -> Self {
        Self::new()
    }
}

/// Registry entry mapping a method name to the trait it belongs to.
/// This drives trait inference from method calls (e.g., `.clone()` → `Clone`).
struct TraitMethodEntry {
    method: &'static str,
    trait_name: &'static str,
}

/// Known trait methods — extend this table to add new method→trait mappings
/// without modifying any match arms.
static TRAIT_METHOD_REGISTRY: &[TraitMethodEntry] = &[
    TraitMethodEntry {
        method: "clone",
        trait_name: "Clone",
    },
    TraitMethodEntry {
        method: "to_string",
        trait_name: "ToString",
    },
    TraitMethodEntry {
        method: "fmt",
        trait_name: "Display",
    },
    TraitMethodEntry {
        method: "eq",
        trait_name: "PartialEq",
    },
    TraitMethodEntry {
        method: "cmp",
        trait_name: "Ord",
    },
    TraitMethodEntry {
        method: "partial_cmp",
        trait_name: "PartialOrd",
    },
    TraitMethodEntry {
        method: "hash",
        trait_name: "Hash",
    },
    TraitMethodEntry {
        method: "default",
        trait_name: "Default",
    },
    TraitMethodEntry {
        method: "into",
        trait_name: "Into",
    },
];

/// The trait bound inference engine
pub struct InferenceEngine {
    /// Current function's type parameters
    type_params: HashSet<String>,
    /// Map from variable names to their type parameters (e.g., "x" -> "T")
    var_to_type_param: HashMap<String, String>,
    /// Parameters declared as a list of a type parameter (`v: Vec<T>` -> "T"): reading an element out of
    /// one by value (`v[0]` returned or bound) copies it, which needs `T: Clone`.
    list_to_type_param: HashMap<String, String>,
}

impl InferenceEngine {
    pub fn new() -> Self {
        InferenceEngine {
            type_params: HashSet::new(),
            var_to_type_param: HashMap::new(),
            list_to_type_param: HashMap::new(),
        }
    }

    /// Infer trait bounds for a function
    pub fn infer_function_bounds(&mut self, func: &FunctionDecl) -> InferredBounds {
        self.infer_function_bounds_with(func, &[])
    }

    /// Infer trait bounds for a method, where `impl_params` are the type parameters of its `impl` block: a parameter
    /// typed `T` there is a generic one just as a function's own `<T>` is, so `y == x` needs `T: PartialEq`. The
    /// bounds come back keyed by name; the caller decides which ones to emit (the impl's own are not repeated).
    pub fn infer_function_bounds_with(&mut self, func: &FunctionDecl, impl_params: &[String]) -> InferredBounds {
        // If function has explicit where clause, skip inference to avoid conflicts
        // This is important for associated type bounds like `where P::Output: Display`
        // where we don't want to accidentally infer `P: Display` for the base type
        if !func.where_clause.is_empty() {
            return InferredBounds::new();
        }

        // Collect type parameter names
        self.type_params = func.type_params.iter().map(|p| p.name.clone()).collect();
        self.type_params.extend(impl_params.iter().cloned());

        // Map function parameters to their type parameters
        self.var_to_type_param.clear();
        for param in &func.parameters {
            // Check for Type::Generic OR Type::Custom with a type parameter name
            let type_param_name = match &param.type_ {
                crate::parser::Type::Generic(name) => Some(name.clone()),
                crate::parser::Type::Custom(name) => {
                    // If the custom type name is one of our type parameters, treat it as generic
                    if self.type_params.contains(name) {
                        Some(name.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(tp_name) = type_param_name {
                self.var_to_type_param.insert(param.name.clone(), tp_name);
            }
        }

        self.list_to_type_param.clear();
        for param in &func.parameters {
            if let crate::parser::Type::Vec(elem) = &param.type_ {
                if let crate::parser::Type::Generic(name) | crate::parser::Type::Custom(name) = elem.as_ref() {
                    if self.type_params.contains(name) {
                        self.list_to_type_param.insert(param.name.clone(), name.clone());
                    }
                }
            }
        }

        let mut bounds = InferredBounds::new();

        // Analyze function body
        self.collect_constraints_from_statements(&func.body, &mut bounds);

        bounds
    }

    /// Collect constraints from a list of statements
    fn collect_constraints_from_statements<'ast>(
        &self,
        statements: &[&'ast Statement<'ast>],
        bounds: &mut InferredBounds,
    ) {
        for stmt in statements {
            self.collect_constraints_from_statement(stmt, bounds);
        }
    }

    /// Collect constraints from a single statement
    fn collect_constraints_from_statement(&self, stmt: &Statement, bounds: &mut InferredBounds) {
        match stmt {
            Statement::Expression { expr, .. } => {
                self.require_clone_for_element_read(expr, bounds);
                self.collect_constraints_from_expression(expr, bounds);
            }
            Statement::Let { value, .. } => {
                self.require_clone_for_element_read(value, bounds);
                self.collect_constraints_from_expression(value, bounds);
            }
            Statement::Return {
                value: Some(expr), ..
            } => {
                self.require_clone_for_element_read(expr, bounds);
                self.collect_constraints_from_expression(expr, bounds);
            }
            Statement::Return { value: None, .. } => {
                // No constraints from bare return
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.collect_constraints_from_expression(condition, bounds);
                self.collect_constraints_from_statements(then_block, bounds);
                if let Some(else_block) = else_block {
                    self.collect_constraints_from_statements(else_block, bounds);
                }
            }
            Statement::Match { value, arms, .. } => {
                self.collect_constraints_from_expression(value, bounds);
                for arm in arms {
                    self.collect_constraints_from_expression(arm.body, bounds);
                    if let Some(guard) = &arm.guard {
                        self.collect_constraints_from_expression(guard, bounds);
                    }
                }
            }
            Statement::For { iterable, body, .. } => {
                // for x in iterable requires IntoIterator
                self.infer_trait_for_expression(iterable, "IntoIterator", bounds);
                self.collect_constraints_from_statements(body, bounds);
            }
            Statement::While {
                condition, body, ..
            } => {
                self.collect_constraints_from_expression(condition, bounds);
                self.collect_constraints_from_statements(body, bounds);
            }
            Statement::Loop { body, .. } => {
                self.collect_constraints_from_statements(body, bounds);
            }
            _ => {
                // Other statement types don't contribute constraints yet
            }
        }
    }

    /// `v[i]` as a value (a returned, bound or tail element of `v: Vec<T>`): the element is copied out of the
    /// list, so `T: Clone`.
    fn require_clone_for_element_read(&self, expr: &Expression, bounds: &mut InferredBounds) {
        if let Expression::Index { object, .. } = expr {
            if let Expression::Identifier { name, .. } = &**object {
                if let Some(tp) = self.list_to_type_param.get(name) {
                    bounds.add_constraint(tp.clone(), "Clone".to_string());
                }
            }
        }
    }

    /// Collect constraints from an expression
    fn collect_constraints_from_expression(&self, expr: &Expression, bounds: &mut InferredBounds) {
        match expr {
            // Binary operators
            Expression::Binary {
                op, left, right, ..
            } => {
                match op {
                    BinaryOp::Add => {
                        // For T + T operations, we need Add<Output = T>
                        self.infer_operator_trait(left, right, "Add", bounds);
                    }
                    BinaryOp::Sub => {
                        self.infer_operator_trait(left, right, "Sub", bounds);
                    }
                    BinaryOp::Mul => {
                        self.infer_operator_trait(left, right, "Mul", bounds);
                    }
                    BinaryOp::Div => {
                        self.infer_operator_trait(left, right, "Div", bounds);
                    }
                    BinaryOp::Eq | BinaryOp::Ne => {
                        if let Some(tp) = self.extract_type_param(left) {
                            bounds.add_constraint(tp, "PartialEq".to_string());
                        }
                        if let Some(tp) = self.extract_type_param(right) {
                            bounds.add_constraint(tp, "PartialEq".to_string());
                        }
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        // Only constrain generic type parameters when they appear in the
                        // comparison. Built-in loops like `idx < lines.len()` must not
                        // add PartialOrd to unrelated generics (e.g. trait reader params).
                        if let Some(tp) = self.extract_type_param(left) {
                            bounds.add_constraint(tp, "PartialOrd".to_string());
                        }
                        if let Some(tp) = self.extract_type_param(right) {
                            bounds.add_constraint(tp, "PartialOrd".to_string());
                        }
                    }
                    _ => {
                        // Other binary ops don't require traits (logical ops, etc.)
                    }
                }

                // Recurse into operands
                self.collect_constraints_from_expression(left, bounds);
                self.collect_constraints_from_expression(right, bounds);
            }

            // Method calls — look up in the trait method registry
            Expression::MethodCall {
                object,
                method,
                arguments,
                ..
            } => {
                if let Some(entry) = TRAIT_METHOD_REGISTRY.iter().find(|e| e.method == method) {
                    self.infer_trait_for_expression(object, entry.trait_name, bounds);
                }

                // Recurse
                self.collect_constraints_from_expression(object, bounds);
                for (_, arg) in arguments {
                    self.collect_constraints_from_expression(arg, bounds);
                }
            }

            // Macro invocations (println!, format!, etc.)
            Expression::MacroInvocation { args, .. } => {
                // Structural format-string detection: if the first argument is a string
                // literal containing format placeholders, infer Display/Debug for the
                // subsequent arguments. Works for any macro, not just specific names.
                if args.len() >= 2 {
                    let labeled_args: Vec<(Option<String>, &Expression)> =
                        args.iter().map(|e| (None, *e)).collect();
                    self.detect_format_string_call(&labeled_args, bounds);
                }

                // Recurse into macro arguments
                for arg in args {
                    self.collect_constraints_from_expression(arg, bounds);
                }
            }

            // Function calls
            Expression::Call {
                arguments,
                function,
                ..
            } => {
                // Structural format-string detection: if the first argument is a string
                // literal containing format placeholders ({} or {:?}) and there are
                // subsequent arguments, infer Display/Debug for those arguments.
                // This works for ANY function that takes a format string, not just
                // specific hard-coded names.
                self.detect_format_string_call(arguments, bounds);

                // Recurse
                self.collect_constraints_from_expression(function, bounds);
                for (_, arg) in arguments {
                    self.collect_constraints_from_expression(arg, bounds);
                }
            }

            // Ternary operator

            // Block expression
            Expression::Block { statements, .. } => {
                self.collect_constraints_from_statements(statements, bounds);
            }

            // Other expressions: recurse as needed
            _ => {
                // TODO: Handle other expression types as needed
            }
        }
    }

    /// Analyze a format string to determine required traits
    fn analyze_format_string<'ast>(
        &self,
        format_str: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        bounds: &mut InferredBounds,
    ) {
        // Simple heuristic: check for {:?} (Debug) vs {} (Display)
        let has_debug = format_str.contains("{:?}") || format_str.contains("{:#?}");
        let has_display = format_str.contains("{}");

        if has_debug {
            for (_, arg) in arguments {
                self.infer_trait_for_expression(arg, "Debug", bounds);
            }
        } else if has_display {
            // Only infer Display if not Debug (Debug takes precedence)
            for (_, arg) in arguments {
                self.infer_trait_for_expression(arg, "Display", bounds);
            }
        }
    }

    /// Infer an operator trait (Add, Sub, Mul, Div) with proper Output type
    /// For T + T, we need T: Add<Output = T> + Copy not just T: Add
    fn infer_operator_trait(
        &self,
        left: &Expression,
        right: &Expression,
        trait_name: &str,
        bounds: &mut InferredBounds,
    ) {
        let left_type_param = self.extract_type_param(left);
        let right_type_param = self.extract_type_param(right);

        // If both operands are the same type parameter (e.g., T + T),
        // we need the trait with Output = T AND Copy (because x is used twice)
        if let (Some(left_tp), Some(right_tp)) = (&left_type_param, &right_type_param) {
            if left_tp == right_tp {
                // T + T requires T: Add<Output = T> + Copy
                let full_bound = format!("{}<Output = {}>", trait_name, left_tp);
                bounds.add_constraint(left_tp.clone(), full_bound);
                // Also need Copy because the same variable is used twice
                bounds.add_constraint(left_tp.clone(), "Copy".to_string());
                return;
            }
        }

        // If left is a type parameter, it needs the operator trait
        if let Some(tp) = left_type_param {
            bounds.add_constraint(tp, trait_name.to_string());
        }
        // If right is a type parameter, it needs the operator trait
        if let Some(tp) = right_type_param {
            bounds.add_constraint(tp, trait_name.to_string());
        }
    }

    /// Infer a trait requirement for an expression
    fn infer_trait_for_expression(
        &self,
        expr: &Expression,
        trait_name: &str,
        bounds: &mut InferredBounds,
    ) {
        // CONSERVATIVE APPROACH for v0.10.0:
        // If we see a trait usage and the function has type parameters,
        // assume ALL type parameters might need this trait.
        // This is conservative but simple and works for most cases.

        // Try to extract type parameter from expression
        if let Some(type_param) = self.extract_type_param(expr) {
            bounds.add_constraint(type_param, trait_name.to_string());
        }
        // Do not fall back to all type parameters — that spuriously bounds generics
        // when comparisons/method calls involve concrete types (see while idx < vec.len()).
    }

    /// Extract type parameter name from an expression
    fn extract_type_param(&self, expr: &Expression) -> Option<String> {
        match expr {
            Expression::Identifier { name, .. } => {
                // Look up the type parameter for this variable
                self.var_to_type_param.get(name).cloned()
            }
            _ => None,
        }
    }

    /// Structural format-string detection for function calls.
    ///
    /// If the first argument is a string literal containing Rust-style format placeholders
    /// (`{}` for Display, `{:?}` / `{:#?}` for Debug) and there are subsequent arguments,
    /// infer the appropriate trait bounds on those arguments.
    ///
    /// This is structural, not name-based: it works for `println`, `format`, `log::info`,
    /// or any user-defined function that takes a format string.
    fn detect_format_string_call<'ast>(
        &self,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        bounds: &mut InferredBounds,
    ) {
        if arguments.len() < 2 {
            return;
        }

        let fmt_str = match &arguments[0].1 {
            Expression::Literal {
                value: crate::parser::Literal::String(s),
                ..
            } => s.as_str(),
            _ => return,
        };

        if !Self::contains_format_placeholder(fmt_str) {
            return;
        }

        let rest: Vec<(Option<String>, &Expression)> = arguments[1..]
            .iter()
            .map(|(l, e)| (l.clone(), *e))
            .collect();
        self.analyze_format_string(fmt_str, &rest, bounds);
    }

    /// Check if a string contains Rust-style format placeholders.
    fn contains_format_placeholder(s: &str) -> bool {
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '{' {
                match chars.peek() {
                    Some('{') => {
                        // Escaped brace `{{` — skip
                        chars.next();
                    }
                    Some('}') | Some(':') => return true,
                    Some(c) if c.is_alphanumeric() => return true,
                    _ => {}
                }
            }
        }
        false
    }
}

impl Default for InferenceEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{Literal, OwnershipHint, Parameter, Type};
    use crate::test_utils::{test_alloc_expr, test_alloc_stmt};

    #[test]
    fn test_infer_display_from_println() {
        let mut engine = InferenceEngine::new();

        let func = FunctionDecl {
            name: "print".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "x".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: None,
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::MacroInvocation {
                    name: "println".to_string(),
                    args: vec![
                        test_alloc_expr(Expression::Literal {
                            value: Literal::String("{}".to_string()),
                            location: None,
                        }),
                        test_alloc_expr(Expression::Identifier {
                            name: "x".to_string(),
                            location: None,
                        }),
                    ],
                    delimiter: crate::parser::MacroDelimiter::Parens,
                    is_repeat: false,
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);

        assert!(!bounds.is_empty());
        let t_bounds = bounds.get_bounds("T");
        assert!(t_bounds.contains(&"Display".to_string()));
    }

    #[test]
    fn test_infer_clone_from_method_call() {
        let mut engine = InferenceEngine::new();

        let func = FunctionDecl {
            name: "duplicate".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "x".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: Some(Type::Generic("T".to_string())),
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::MethodCall {
                    object: test_alloc_expr(Expression::Identifier {
                        name: "x".to_string(),
                        location: None,
                    }),
                    method: "clone".to_string(),
                    type_args: None,
                    arguments: vec![],
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);

        assert!(!bounds.is_empty());
        let t_bounds = bounds.get_bounds("T");
        assert!(t_bounds.contains(&"Clone".to_string()));
    }

    #[test]
    fn test_infer_add_from_binary_op() {
        let mut engine = InferenceEngine::new();

        let func = FunctionDecl {
            is_pub: false,
            is_extern: false,
            name: "add".to_string(),
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![
                Parameter {
                    name: "x".to_string(),
                    pattern: None,
                    type_: Type::Generic("T".to_string()),
                    ownership: OwnershipHint::Inferred,
                    is_mutable: false,
                    decorators: Vec::new(),
                },
                Parameter {
                    name: "y".to_string(),
                    pattern: None,
                    type_: Type::Generic("T".to_string()),
                    ownership: OwnershipHint::Inferred,
                    is_mutable: false,
                    decorators: Vec::new(),
                },
            ],
            return_type: Some(Type::Generic("T".to_string())),
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::Binary {
                    op: BinaryOp::Add,
                    left: test_alloc_expr(Expression::Identifier {
                        name: "x".to_string(),
                        location: None,
                    }),
                    right: test_alloc_expr(Expression::Identifier {
                        name: "y".to_string(),
                        location: None,
                    }),
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);

        assert!(!bounds.is_empty());
        let t_bounds = bounds.get_bounds("T");
        // Now infers Add<Output = T> instead of just Add for same-type operands
        assert!(
            t_bounds.iter().any(|b| b.starts_with("Add")),
            "Expected Add bound, got: {:?}",
            t_bounds
        );
    }

    /// Structural format-string detection: any call with a format string ("{}", x) should
    /// infer Display, regardless of the function name. This is NOT hard-coded to println.
    #[test]
    fn test_infer_display_from_call_with_format_string() {
        let mut engine = InferenceEngine::new();

        // fn log_value<T>(item: T) { custom_logger("{}", item) }
        let func = FunctionDecl {
            name: "log_value".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "item".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: None,
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::Call {
                    function: test_alloc_expr(Expression::Identifier {
                        name: "custom_logger".to_string(),
                        location: None,
                    }),
                    arguments: vec![
                        (
                            None,
                            test_alloc_expr(Expression::Literal {
                                value: Literal::String("{} logged".to_string()),
                                location: None,
                            }),
                        ),
                        (
                            None,
                            test_alloc_expr(Expression::Identifier {
                                name: "item".to_string(),
                                location: None,
                            }),
                        ),
                    ],
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);
        let t_bounds = bounds.get_bounds("T");
        assert!(
            t_bounds.contains(&"Display".to_string()),
            "Format string '{{}} logged' + arg should infer Display via structure, got: {:?}",
            t_bounds
        );
    }

    /// {:?} in any call should infer Debug, not Display.
    #[test]
    fn test_infer_debug_from_call_with_debug_format_string() {
        let mut engine = InferenceEngine::new();

        let func = FunctionDecl {
            name: "debug_it".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "val".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: None,
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::Call {
                    function: test_alloc_expr(Expression::Identifier {
                        name: "write_log".to_string(),
                        location: None,
                    }),
                    arguments: vec![
                        (
                            None,
                            test_alloc_expr(Expression::Literal {
                                value: Literal::String("debug: {:?}".to_string()),
                                location: None,
                            }),
                        ),
                        (
                            None,
                            test_alloc_expr(Expression::Identifier {
                                name: "val".to_string(),
                                location: None,
                            }),
                        ),
                    ],
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);
        let t_bounds = bounds.get_bounds("T");
        assert!(
            t_bounds.contains(&"Debug".to_string()),
            "Format string 'debug: {{:?}}' should infer Debug, got: {:?}",
            t_bounds
        );
    }

    /// A call with a plain string (no placeholders) should NOT infer Display.
    #[test]
    fn test_no_spurious_display_from_plain_string_arg() {
        let mut engine = InferenceEngine::new();

        // fn foo<T>(item: T) { some_fn("hello", item) }
        // "hello" has no {} — no Display inference
        let func = FunctionDecl {
            name: "foo".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "item".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: None,
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Expression {
                expr: test_alloc_expr(Expression::Call {
                    function: test_alloc_expr(Expression::Identifier {
                        name: "some_fn".to_string(),
                        location: None,
                    }),
                    arguments: vec![
                        (
                            None,
                            test_alloc_expr(Expression::Literal {
                                value: Literal::String("hello world".to_string()),
                                location: None,
                            }),
                        ),
                        (
                            None,
                            test_alloc_expr(Expression::Identifier {
                                name: "item".to_string(),
                                location: None,
                            }),
                        ),
                    ],
                    location: None,
                }),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);
        let t_bounds = bounds.get_bounds("T");
        assert!(
            !t_bounds.contains(&"Display".to_string()),
            "Plain string 'hello world' (no {{}}) should NOT infer Display, got: {:?}",
            t_bounds
        );
    }

    /// Registry-driven: .to_string() on a generic should infer ToString via the registry table.
    #[test]
    fn test_infer_tostring_from_method_call_via_registry() {
        let mut engine = InferenceEngine::new();

        let func = FunctionDecl {
            name: "stringify".to_string(),
            is_pub: false,
            is_extern: false,
            decorators: vec![],
            type_params: vec![TypeParam {
                name: "T".to_string(),
                bounds: vec![],
            }],
            parameters: vec![Parameter {
                name: "val".to_string(),
                pattern: None,
                type_: Type::Generic("T".to_string()),
                ownership: OwnershipHint::Inferred,
                is_mutable: false,
                decorators: Vec::new(),
            }],
            return_type: Some(Type::String),
            return_decorators: Vec::new(),
            is_async: false,
            body: vec![test_alloc_stmt(Statement::Return {
                value: Some(test_alloc_expr(Expression::MethodCall {
                    object: test_alloc_expr(Expression::Identifier {
                        name: "val".to_string(),
                        location: None,
                    }),
                    method: "to_string".to_string(),
                    arguments: vec![],
                    type_args: None,
                    location: None,
                })),
                location: None,
            })],
            where_clause: vec![],
            parent_type: None,
            impl_trait: None,
            doc_comment: None,
        };

        let bounds = engine.infer_function_bounds(&func);
        let t_bounds = bounds.get_bounds("T");
        assert!(
            t_bounds.contains(&"ToString".to_string()),
            "Expected ToString from .to_string() via registry, got: {:?}",
            t_bounds
        );
    }
}
