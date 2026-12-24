//! Rust Leakage Detection
//!
//! Rejects Rust-specific patterns in Windjammer code.
//! These patterns expose Rust internals that the compiler handles automatically.

use crate::error::SourceLocation;
use crate::linter::{LintCategory, LintCollector, LintDiagnostic, LintLevel};
use crate::parser::ast::core::{Expression, FunctionDecl, Item, Parameter, Program, Statement};
use crate::parser::ast::operators::UnaryOp;
use crate::parser::ast::types::Type;
use crate::parser::ast::OwnershipHint;
use crate::parser::Literal;
use crate::source_map::Location;

/// Convert AST location to error SourceLocation
fn to_source_location(loc: Option<Location>, default_file: &str) -> SourceLocation {
    loc.map(|l| SourceLocation {
        file: l.file.to_string_lossy().to_string(),
        line: l.line,
        column: l.column,
    })
    .unwrap_or_else(|| SourceLocation::new(default_file, 1, 1))
}

/// Rust Leakage Linter - detects Rust-specific patterns in Windjammer source
pub struct RustLeakageLinter<'ast> {
    collector: LintCollector,
    default_file: String,
    /// When true, we're inside a trait impl - don't warn on &self/&mut self (trait requires it)
    in_trait_impl: bool,
    /// True spans from the parser (`Parser::span_snapshot`). Without them, lints fall back to the
    /// legacy AST `location`, which is the position of the token *after* a node (an inference
    /// identity key, not a diagnostic span) or, for parameters, the file start.
    spans: Option<crate::parser::SpanSnapshot>,
    /// True spans used only for W0016 (the `self` of a bodyless trait method); other lints keep their legacy locations.
    receiver_spans: Option<crate::parser::SpanSnapshot>,
    /// The source text, when the caller has it: lets W0005 stay silent for a clone the compiler would not replace (`clone_use`).
    source: Option<String>,
    _phantom: std::marker::PhantomData<&'ast ()>,
}

impl<'ast> RustLeakageLinter<'ast> {
    pub fn new(default_file: impl Into<String>) -> Self {
        Self {
            collector: LintCollector::new(),
            default_file: default_file.into(),
            in_trait_impl: false,
            spans: None,
            receiver_spans: None,
            source: None,
            _phantom: std::marker::PhantomData,
        }
    }

    /// Give the linter the source text, so W0005 does not ask for a clone to be deleted where deleting it would leave a value used after
    /// a move (`clone_use`).
    pub fn with_source(mut self, source: &str) -> Self {
        self.source = Some(source.to_string());
        self
    }

    /// Locate W0016 with the parser's true spans (see `Parser::enable_span_log`).
    pub fn with_receiver_spans(mut self, spans: crate::parser::SpanSnapshot) -> Self {
        self.receiver_spans = Some(spans);
        self
    }

    /// Locate diagnostics with the parser's true spans (see `Parser::enable_span_log`).
    pub fn with_spans(mut self, spans: crate::parser::SpanSnapshot) -> Self {
        self.spans = Some(spans);
        self
    }

    /// W0005 only: is this clone of a local that is used again? Then the compiler may not replace it, and the warning stays quiet.
    fn clone_may_be_needed(&self, expr: &Expression<'ast>, legacy: &Option<Location>) -> bool {
        let Some(source) = &self.source else { return false };
        let loc = self.loc_for_expr(expr, legacy);
        super::clone_use::receiver_is_used_again(source, loc.line, loc.column)
    }

    fn loc_for_expr(&self, expr: &Expression<'ast>, legacy: &Option<Location>) -> SourceLocation {
        match self.spans.as_ref().and_then(|s| s.expr(expr)) {
            Some(sp) => SourceLocation::new(self.default_file.clone(), sp.line, sp.column),
            None => to_source_location(legacy.clone(), &self.default_file),
        }
    }

    /// Where a bodyless trait method's `self` is written (its true span; the file start without spans).
    fn receiver_location(&self, params: &[Parameter<'_>]) -> SourceLocation {
        match self.receiver_spans.as_ref().or(self.spans.as_ref()).and_then(|s| s.param(params, 0)) {
            Some(sp) => SourceLocation::new(self.default_file.clone(), sp.line, sp.column),
            None => SourceLocation::new(self.default_file.clone(), 1, 1),
        }
    }

    fn param_location(&self, func: &FunctionDecl<'ast>, index: usize, file: &str) -> SourceLocation {
        match self.spans.as_ref().and_then(|s| s.param(&func.parameters, index)) {
            Some(sp) => SourceLocation::new(file, sp.line, sp.column),
            None => SourceLocation::new(file, 1, 1),
        }
    }

    /// Run all Rust leakage checks on a program
    pub fn lint_program(&mut self, program: &Program<'ast>) {
        for item in &program.items {
            self.check_item(item);
        }
        self.check_trailing_returns(program);
        self.check_missing_values(program);
        self.check_trait_receivers(program);
        for m in super::mixed_int_width::mixed_widths(program) {
            self.collector.add(LintDiagnostic {
                lint_name: "W0013".to_string(),
                category: LintCategory::Correctness,
                level: LintLevel::Warning,
                message: format!("mixed integer widths `{}` and `{}` without an explicit conversion", m.left, m.right),
                location: to_source_location(m.location, &self.default_file),
                help: Some(format!("convert one side explicitly, e.g. `{}(x)`", m.right)),
                note: Some("ADR-0015: explicit widths are never silently widened or narrowed".to_string()),
                suggestion: None,
            });
        }
    }

    /// W0016: a bodyless trait method must declare `&self` or `&mut self` (no body to infer it from).
    fn check_trait_receivers(&mut self, program: &Program<'ast>) {
        for u in super::trait_receiver::undeclared_receivers(program) {
            self.collector.add(LintDiagnostic {
                lint_name: "W0016".to_string(),
                category: LintCategory::Correctness,
                level: LintLevel::Warning,
                message: format!("trait method `{}` has no body and does not declare its receiver", u.method),
                location: self.receiver_location(u.params),
                help: Some("in a trait method without a body, write `&self` when no implementation changes `self` and `&mut self` when one does: this is the one place a receiver takes `&`. Implementations and every other method keep plain `self` (ownership is inferred from the body), and parameters never take `&`".to_string()),
                note: Some("`self` alone is inferred from a body; a trait method has none, so the trait declares the receiver and every implementation follows it".to_string()),
                suggestion: None,
            });
        }
    }

    /// W0011 (ADR-0015 #4): declared return type but the body definitely ends without a value.
    fn check_missing_values(&mut self, program: &Program<'ast>) {
        for m in super::missing_value::missing_values(program) {
            let location = to_source_location(m.location, &self.default_file);
            self.collector.add(LintDiagnostic {
                lint_name: "W0011".to_string(),
                category: LintCategory::Correctness,
                level: LintLevel::Error,
                message: format!("function `{}` declares a return type but ends without a value: {}", m.function, m.reason),
                location,
                help: Some("end the body with the value as its final expression (no `return` needed), or remove the return type".to_string()),
                note: Some("ADR-0015 #4: the final expression is the function's value".to_string()),
                suggestion: None,
            });
        }
    }

    /// W0009 (ADR-0015 #4): `return x` as the last statement; the final expression is the value.
    fn check_trailing_returns(&mut self, program: &Program<'ast>) {
        for t in super::trailing_return::tail_returns(program) {
            let location = SourceLocation {
                file: t.location.file.to_string_lossy().to_string(),
                line: t.location.line,
                column: t.location.column,
            };
            self.collector.add(LintDiagnostic {
                lint_name: "W0009".to_string(),
                category: LintCategory::Style,
                level: LintLevel::Warning,
                message: if t.has_value {
                    "trailing `return` is redundant".to_string()
                } else {
                    "trailing bare `return` is redundant".to_string()
                },
                location,
                help: Some(if t.has_value {
                    "drop `return`: the final expression is the function's value (or run `wj fix`)".to_string()
                } else {
                    "remove the trailing `return`".to_string()
                }),
                note: Some("ADR-0015 #4: implicit final expression is canonical; `return` is for early exit".to_string()),
                suggestion: None,
            });
        }
    }

    fn check_item(&mut self, item: &Item<'ast>) {
        match item {
            Item::Function { decl, location } => {
                self.in_trait_impl = false;
                self.check_function(decl, location.clone());
            }
            Item::Impl { block, location } => {
                let prev = self.in_trait_impl;
                self.in_trait_impl = block.trait_name.is_some();
                for func in &block.functions {
                    self.check_function(func, location.clone());
                }
                self.in_trait_impl = prev;
            }
            Item::Mod { items, .. } => {
                for sub_item in items {
                    self.check_item(sub_item);
                }
            }
            _ => {}
        }
    }

    fn check_function(&mut self, func: &FunctionDecl<'ast>, fallback_loc: Option<Location>) {
        let file = fallback_loc
            .as_ref()
            .map(|l| l.file.to_string_lossy().to_string())
            .unwrap_or_else(|| self.default_file.clone());

        // W0001: Explicit ownership annotations - skip for extern fn and trait impls
        if !func.is_extern && !self.in_trait_impl {
            for (i, param) in func.parameters.iter().enumerate() {
                let loc = self.param_location(func, i, &file);
                self.check_explicit_ownership(param, loc.clone());
                self.check_param_type(param, loc);
            }
        }

        // Check body for unwrap, iter, explicit borrows
        for stmt in &func.body {
            self.check_statement(stmt, &file);
        }
    }

    /// W0001: Explicit ownership annotations (&self, &mut self, &T in params)
    fn check_explicit_ownership(&mut self, param: &Parameter<'ast>, location: SourceLocation) {
        if crate::parser::edit_marker::is_edit_parameter(param) {
            return; // `edit x: T` is the 0.50.0 marker, not a Rust reference
        }
        let (hint, param_name) = match &param.ownership {
            OwnershipHint::Ref => ("&", param.name.as_str()),
            OwnershipHint::Mut => ("&mut", param.name.as_str()),
            _ => return,
        };

        // For self parameter, suggest "self"
        let suggestion = if param_name == "self" {
            format!("write `self` instead of `{hint}self`")
        } else {
            format!("write `{param_name}` instead of `{hint}{}{param_name}`", if hint == "&" { "" } else { " " })
        };

        let note = if param_name == "self" {
            if hint == "&mut" {
                "the compiler will add `&mut` based on usage".to_string()
            } else {
                "Windjammer infers ownership automatically".to_string()
            }
        } else {
            "Windjammer infers borrowing automatically".to_string()
        };

        self.collector.add(LintDiagnostic {
            lint_name: "W0001".to_string(),
            category: LintCategory::Style,
            level: LintLevel::Error,
            message: "explicit ownership annotation".to_string(),
            location,
            help: Some(suggestion.clone()),
            note: Some(note),
            suggestion: Some(suggestion),
        });
    }

    fn check_statement(&mut self, stmt: &Statement<'ast>, file: &str) {
        match stmt {
            Statement::Let {
                value, else_block, ..
            } => {
                self.check_expression(value, file);
                if let Some(block) = else_block {
                    for s in block {
                        self.check_statement(s, file);
                    }
                }
            }
            Statement::Expression { expr, .. } => self.check_expression(expr, file),
            Statement::Assignment { target, value, .. } => {
                self.check_expression(target, file);
                self.check_expression(value, file);
            }
            Statement::Return {
                value: Some(expr), ..
            } => self.check_expression(expr, file),
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.check_expression(condition, file);
                for s in then_block {
                    self.check_statement(s, file);
                }
                if let Some(block) = else_block {
                    for s in block {
                        self.check_statement(s, file);
                    }
                }
            }
            Statement::Match { value, arms, .. } => {
                self.check_expression(value, file);
                for arm in arms {
                    self.check_expression(arm.body, file);
                }
            }
            Statement::For { iterable, body, .. } => {
                self.check_expression(iterable, file);
                for s in body {
                    self.check_statement(s, file);
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                self.check_expression(condition, file);
                for s in body {
                    self.check_statement(s, file);
                }
            }
            Statement::Loop { body, .. } => {
                for s in body {
                    self.check_statement(s, file);
                }
            }
            Statement::Defer { statement, .. } => self.check_statement(statement, file),
            _ => {}
        }
    }

    fn check_expression(&mut self, expr: &Expression<'ast>, file: &str) {
        match expr {
            Expression::MethodCall {
                method,
                object,
                arguments,
                location,
                ..
            } => {
                // W0002: .unwrap() and .expect()
                if method == "unwrap" || method == "expect" {
                    let loc = self.loc_for_expr(expr, location);
                    self.collector.add(LintDiagnostic {
                        lint_name: "W0002".to_string(),
                        category: LintCategory::Correctness,
                        level: LintLevel::Error,
                        message: format!("explicit .{}() call", method),
                        location: loc,
                        help: Some(
                            if matches!(object, Expression::MethodCall { method: m, .. } if m == "parse") {
                                "parsing can fail: write `s.parse::<int>() ?? 0` for a fallback, `s.parse::<int>()?` to pass the error up, or `match s.parse::<int>() { Ok(n) => .., Err(_) => .. }`"
                            } else {
                                "write `x ?? default` instead of `x.unwrap()`; or propagate with `x?`, or handle it with `match` / `if let`"
                            }
                            .to_string(),
                        ),
                        note: Some("`.unwrap()` stops the program when the value is absent; `??` supplies a fallback instead".to_string()),
                        suggestion: Some(
                            "replace `.unwrap()` with `?? default`".to_string(),
                        ),
                    });
                }

                // W0003: .iter() and .iter_mut()
                if method == "iter" || method == "iter_mut" {
                    let loc = self.loc_for_expr(expr, location);
                    self.collector.add(LintDiagnostic {
                        lint_name: "W0003".to_string(),
                        category: LintCategory::Style,
                        level: LintLevel::Error,
                        message: "explicit .iter() call".to_string(),
                        location: loc,
                        help: Some("write `for x in items` instead of `for x in items.iter()`".to_string()),
                        note: Some("Windjammer supports direct iteration".to_string()),
                        suggestion: Some(
                            "remove .iter() - use the collection directly".to_string(),
                        ),
                    });
                }

                // W0005: .clone() - Rust leakage, compiler handles cloning automatically
                if crate::type_classification::is_language_level_explicit_clone(method)
                    && arguments.is_empty()
                    && !self.clone_may_be_needed(expr, location)
                {
                    let loc = self.loc_for_expr(expr, location);
                    self.collector.add(LintDiagnostic {
                        lint_name: "W0005".to_string(),
                        category: LintCategory::Style,
                        level: LintLevel::Warning,
                        message: "explicit .clone() call".to_string(),
                        location: loc,
                        help: Some(
                            "write `x` instead of `x.clone()`: the compiler copies values when they are used again"
                                .to_string(),
                        ),
                        note: Some(
                            "Windjammer auto-clones values when moved and used again".to_string(),
                        ),
                        suggestion: Some(
                            "remove .clone() and let the compiler handle it".to_string(),
                        ),
                    });
                }

                // W0006: `"…".to_string()` — string literals are already `string`.
                if method == "to_string"
                    && arguments.is_empty()
                    && matches!(
                        &**object,
                        Expression::Literal {
                            value: Literal::String(_),
                            ..
                        }
                    )
                {
                    let loc = self.loc_for_expr(expr, location);
                    self.collector.add(LintDiagnostic {
                        lint_name: "W0006".to_string(),
                        category: LintCategory::Style,
                        level: LintLevel::Error,
                        message: "string literal `.to_string()` is forbidden Rust leakage"
                            .to_string(),
                        location: loc,
                        help: Some(
                            "write `\"text\"` instead of `\"text\".to_string()`"
                                .to_string(),
                        ),
                        note: Some(
                            "a string literal is already a `string`, so the call adds nothing"
                                .to_string(),
                        ),
                        suggestion: Some("remove `.to_string()`".to_string()),
                    });
                }

                self.check_expression(object, file);
                for (_, arg) in arguments {
                    self.check_expression(arg, file);
                }
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                // W0004: Explicit borrowing in function call args (&expr)
                for (_, arg) in arguments {
                    self.check_call_argument(arg, file);
                }
                self.check_expression(function, file);
            }
            Expression::Unary {
                op: _,
                operand,
                ..
            } => {
                // W0004: &expr or &mut expr used as standalone (e.g. in assignment)
                // We check this in check_call_argument for Call args
                // For Unary in other contexts, we could warn - but &x in let y = &x might be intentional
                // The design says to check "explicit borrow in function call" - so we focus on Call args
                self.check_expression(operand, file);
            }
            Expression::Binary { left, right, .. } => {
                self.check_expression(left, file);
                self.check_expression(right, file);
            }
            Expression::FieldAccess { object, .. } => self.check_expression(object, file),
            Expression::Index { object, index, .. } => {
                self.check_expression(object, file);
                self.check_expression(index, file);
            }
            Expression::StructLiteral { fields, .. } => {
                for (_, value) in fields {
                    self.check_expression(value, file);
                }
            }
            Expression::Array { elements, .. } => {
                for elem in elements {
                    self.check_expression(elem, file);
                }
            }
            Expression::Tuple { elements, .. } => {
                for elem in elements {
                    self.check_expression(elem, file);
                }
            }
            Expression::Block { statements, .. } => {
                for stmt in statements {
                    self.check_statement(stmt, file);
                }
            }
            Expression::Closure { body, .. } => self.check_expression(body, file),
            Expression::Cast { expr, .. } => self.check_expression(expr, file),
            Expression::Range { start, end, .. } => {
                self.check_expression(start, file);
                self.check_expression(end, file);
            }
            Expression::MapLiteral { pairs, .. } => {
                for (k, v) in pairs {
                    self.check_expression(k, file);
                    self.check_expression(v, file);
                }
            }
            Expression::TryOp { expr, .. } => self.check_expression(expr, file),
            Expression::Await { expr, .. } => self.check_expression(expr, file),
            Expression::AsyncCall { expr, .. } | Expression::SpawnCall { expr, .. } => {
                self.check_expression(expr, file)
            }
            Expression::Scope { body, .. } => self.check_expression(body, file),
            Expression::Select { arms, .. } => {
                for a in arms {
                    if let Some(s) = a.source {
                        self.check_expression(s, file);
                    }
                    self.check_expression(a.body, file);
                }
            }
            Expression::MacroInvocation { args, .. } => {
                for arg in args {
                    self.check_expression(arg, file);
                }
            }
            Expression::Literal { .. } | Expression::Identifier { .. } => {}
        }
    }

    /// The node at `location` is written `edit` (a marked argument lowers to the same node as `&mut a`).
    /// Read at the node's true span when there is one: an argument inside a string interpolation (`"${f(edit a)}"`)
    /// carries a location relative to the interpolation.
    fn is_edit_marker(
        &self,
        arg: &Expression<'ast>,
        location: &Option<crate::source_map::Location>,
    ) -> bool {
        let Some(source) = &self.source else {
            return false;
        };
        let (line, column) = match self.spans.as_ref().and_then(|s| s.expr(arg)) {
            Some(sp) => (sp.line, sp.column),
            None => match location {
                Some(l) => (l.line, l.column),
                None => return false,
            },
        };
        // inside `${..}` the column is an interpolation key (`source_map::INTERP_COLUMN_BASE`): read the one in the line
        let column = crate::source_map::display_column(column);
        let Some(text) = source.lines().nth(line.saturating_sub(1)) else {
            return false;
        };
        text.chars()
            .skip(column.saturating_sub(1))
            .collect::<String>()
            .starts_with("edit")
    }

    /// W0004: Check if a function call argument is an explicit borrow (&expr)
    fn check_call_argument(&mut self, arg: &Expression<'ast>, file: &str) {
        if let Expression::Unary {
            op: UnaryOp::Ref | UnaryOp::MutRef,
            operand: _,
            location,
            ..
        } = arg
        {
            if self.is_edit_marker(arg, location) {
                return; // `f(edit a)`: the 0.50.0 marker, checked by WJ0218
            }
            let loc = self.loc_for_expr(arg, location);
            self.collector.add(LintDiagnostic {
                lint_name: "W0004".to_string(),
                category: LintCategory::Style,
                level: LintLevel::Error,
                message: "explicit borrow in function call".to_string(),
                location: loc,
                help: Some("write `f(x)` instead of `f(&x)`: the compiler decides how to pass the value".to_string()),
                note: Some("Windjammer infers borrowing automatically".to_string()),
                suggestion: Some("remove `&` or `&mut`".to_string()),
            });
        } else {
            self.check_expression(arg, file);
        }
    }

    /// Check for explicit reference types in parameters (e.g. &str, &Camera)
    fn check_param_type(&mut self, param: &Parameter<'ast>, location: SourceLocation) {
        match &param.type_ {
            Type::Reference(_) | Type::MutableReference(_) => {
                self.collector.add(LintDiagnostic {
                    lint_name: "W0001".to_string(),
                    category: LintCategory::Style,
                    level: LintLevel::Error,
                    message: "explicit reference type in parameter".to_string(),
                    location,
                    help: Some(format!(
                        "write `{0}: T` instead of `{0}: &T`: remove the `&`, the compiler infers borrowing",
                        param.name
                    )),
                    note: Some("Windjammer infers borrowing automatically".to_string()),
                    suggestion: Some(format!("use `{}` without reference type", param.name)),
                });
            }
            _ => {}
        }
    }

    /// Source-level checks (ADR-0014 W0007/W0008): macro spellings and `{}` format strings.
    pub fn lint_source(&mut self, source: &str) {
        for diag in super::surface_syntax::diagnostics(&self.default_file, source) {
            self.collector.add(diag);
        }
        for off in super::dollar_escape::find(source) {
            let (line, column) = super::redundant_as_str::line_col(source, off);
            self.collector.add(LintDiagnostic {
                lint_name: "W0017".to_string(),
                category: LintCategory::Correctness,
                level: LintLevel::Warning,
                message: super::dollar_escape::MESSAGE.to_string(),
                location: SourceLocation { file: self.default_file.clone(), line, column },
                help: Some(super::dollar_escape::HELP.to_string()),
                note: None,
                suggestion: Some(super::dollar_escape::REPLACEMENT.to_string()),
            });
        }
        for off in super::redundant_as_str::find(source) {
            let (line, column) = super::redundant_as_str::line_col(source, off);
            self.collector.add(LintDiagnostic {
                lint_name: "W0012".to_string(),
                category: LintCategory::Style,
                level: LintLevel::Warning,
                message: "`.as_str()` is redundant: Windjammer has one string type".to_string(),
                location: SourceLocation { file: self.default_file.clone(), line, column },
                help: Some("remove `.as_str()` (or run `wj fix`)".to_string()),
                note: Some("every backend treats `.as_str()` as identity".to_string()),
                suggestion: Some(String::new()),
            });
        }
    }

    pub fn into_diagnostics(self) -> Vec<LintDiagnostic> {
        self.collector.into_diagnostics()
    }

    pub fn diagnostics(&self) -> &[LintDiagnostic] {
        self.collector.diagnostics()
    }
}

/// Set (to `1`) on the `wj build` child of `wj run --compiled`: error-level lints print as warnings and do not fail
/// the build (`run_lint_if_enabled`).
pub const RUN_LINTS_WARN: &str = "WJ_RUN_LINTS_WARN";

/// The line after the lints a run printed as warnings: they did not stop it, and `wj fix` rewrites what it can.
pub fn run_note(file: &str) -> String {
    format!("note: these lints do not stop `wj run` (`wj build` refuses them); `wj fix {file}` rewrites the ones it can\n")
}

/// The lints of `text` parsed with true spans (`None` when it does not parse): `lint_program` only, like the program the build holds.
fn lint_with_receiver_spans(file_name: &str, text: &str) -> Option<Vec<LintDiagnostic>> {
    let (n, t) = (file_name.to_string(), text.to_string());
    std::panic::catch_unwind(move || {
        let tokens = crate::lexer::Lexer::new(&t).tokenize_with_locations();
        let mut parser = crate::parser::Parser::new_with_source(tokens, n.clone(), t.clone());
        parser.enable_span_log();
        let program = parser.parse().ok()?;
        let mut linter = RustLeakageLinter::new(&n).with_receiver_spans(parser.span_snapshot()).with_source(&t);
        linter.lint_program(&program);
        Some(linter.diagnostics().to_vec())
    })
    .ok()
    .flatten()
}

/// Run the Rust leakage linter on a program and emit diagnostics to stderr.
/// Returns `Err` if any diagnostic is an error-level lint (unless `RUN_LINTS_WARN` is set: then they are warnings).
pub fn run_lint_if_enabled(
    enable_lint: bool,
    file: &std::path::Path,
    program: &Program,
) -> Result<(), String> {
    if !enable_lint {
        return Ok(());
    }
    let file_name = file.to_string_lossy().to_string();
    let source = std::fs::read_to_string(file).ok();
    // The caller's `program` carries no spans: W0016 would point at the file start. The source is parsed again
    // with the span log on (as `lint_text` does) so the diagnostic carries the real position of the `self`.
    let located = source.as_deref().and_then(|text| lint_with_receiver_spans(&file_name, text));
    let diagnostics: Vec<LintDiagnostic> = match located {
        Some(found) => found,
        None => {
            let mut linter = RustLeakageLinter::new(&file_name);
            // the text lets W0005 stay quiet for a clone the compiler would not replace (`clone_use`)
            if let Some(text) = &source {
                linter = linter.with_source(text);
            }
            linter.lint_program(program);
            linter.diagnostics().to_vec()
        }
    };
    // `wj run --compiled` builds with `RUN_LINTS_WARN` set: the lints `wj build` refuses are warnings there and the
    // program still runs (predictions warn, never refuse)
    let warn_only = crate::compiler_config::env_flag(RUN_LINTS_WARN);
    let mut has_errors = false;
    for diag in &diagnostics {
        if warn_only && diag.level == LintLevel::Error {
            let mut d = diag.clone();
            d.level = LintLevel::Warning;
            crate::neprintln!("{}", d);
            has_errors = true;
            continue;
        }
        crate::neprintln!("{}", diag);
        if diag.level == LintLevel::Error {
            has_errors = true;
        }
    }
    if warn_only {
        if has_errors {
            let cwd = std::env::current_dir().ok();
            let shown = cwd.as_deref().and_then(|c| file.strip_prefix(c).ok()).unwrap_or(file);
            crate::neprint!("{}", run_note(&shown.display().to_string()));
        }
        return Ok(());
    }
    if has_errors {
        Err(format!(
            "Rust leakage errors in {} -- fix or use `extern fn` for FFI",
            file_name
        ))
    } else {
        Ok(())
    }
}
