//! `add_twice(edit x, x)`: a call lends `x` to its `edit` parameter and reads `x` for a plain one. The spec evaluates
//! every argument before the body runs (SPEC-EXPR-007), so the plain argument is the value `x` has at the call. In Rust
//! `add_twice(&mut x, x)` reads `x` while it is lent (rustc E0503 / E0502), so the plain argument is evaluated first,
//! into a temporary: `{ let __wj_arg1 = x; add_twice(&mut x, __wj_arg1) }`.
//!
//! Only a call that lends a place another argument reads is changed. The lent arguments are the marked ones, which
//! `wj check` matches with the declared parameter modes (WJ0218); two lent places never overlap (WJ0219).

use super::element_borrow_conflict::{overlaps, written_path};
use super::CodeGenerator;
use crate::analyzer::FunctionSignature;
use crate::parser::{Expression, UnaryOp};

/// The place an `edit` argument lends.
fn lent_place<'e, 'ast>(arg: &'e Expression<'ast>) -> Option<&'e Expression<'ast>> {
    match arg {
        Expression::Unary {
            op: UnaryOp::MutRef,
            operand,
            ..
        } => Some(operand),
        _ => None,
    }
}

/// The value of `e` reads a place that overlaps `place` (a field path; an element counts as its whole collection).
fn reads(e: &Expression<'_>, place: &str) -> bool {
    match e {
        Expression::Literal { .. } => false,
        Expression::Identifier { .. } => written_path(e).is_some_and(|p| overlaps(&p, place)),
        Expression::FieldAccess { object, .. } => match written_path(e) {
            Some(p) => overlaps(&p, place) || index_reads(object, place),
            None => reads(object, place),
        },
        Expression::Index { object, index, .. } => reads(object, place) || reads(index, place),
        Expression::Binary { left, right, .. } => reads(left, place) || reads(right, place),
        Expression::Unary { operand, .. } => reads(operand, place),
        Expression::Cast { expr, .. } | Expression::TryOp { expr, .. } => reads(expr, place),
        Expression::MethodCall {
            object, arguments, ..
        } => reads(object, place) || arguments.iter().any(|(_, a)| reads(a, place)),
        // anything else (a closure, a block, a macro, a call of a local closure): any mention of the variable
        _ => {
            CodeGenerator::variable_used_in_expression(e, place.split('.').next().unwrap_or(place))
        }
    }
}

/// An index inside the place `e` reads `place` (`edit v[i]` reads `i`, not `v`).
fn index_reads(e: &Expression<'_>, place: &str) -> bool {
    match e {
        Expression::FieldAccess { object, .. } => index_reads(object, place),
        Expression::Index { object, index, .. } => {
            index_reads(object, place) || reads(index, place)
        }
        _ => false,
    }
}

/// Evaluating `e` can do something besides reading (a call), so it keeps its turn.
fn has_effects(e: &Expression<'_>) -> bool {
    match e {
        Expression::Literal { .. } | Expression::Identifier { .. } | Expression::Closure { .. } => {
            false
        }
        Expression::FieldAccess { object, .. } => has_effects(object),
        Expression::Index { object, index, .. } => has_effects(object) || has_effects(index),
        Expression::Binary { left, right, .. } => has_effects(left) || has_effects(right),
        Expression::Unary { operand, .. } => has_effects(operand),
        Expression::Cast { expr, .. } => has_effects(expr),
        _ => true,
    }
}

/// Which arguments are evaluated before the call: each one that reads a place another argument lends, and each earlier
/// plain one with effects (arguments are evaluated left to right).
fn evaluated_first(arguments: &[(Option<String>, &Expression<'_>)]) -> Vec<bool> {
    let lent: Vec<Option<String>> = arguments
        .iter()
        .map(|(_, a)| lent_place(a).and_then(written_path))
        .collect();
    let mut first: Vec<bool> = arguments
        .iter()
        .enumerate()
        .map(|(i, (_, a))| {
            let others = lent.iter().enumerate().filter(|(j, _)| *j != i);
            let mut others = others.filter_map(|(_, p)| p.as_deref());
            match lent_place(a) {
                Some(place) => others.any(|p| index_reads(place, p)),
                None => others.any(|p| reads(a, p)),
            }
        })
        .collect();
    if let Some(last) = first.iter().rposition(|f| *f) {
        for (f, (_, a)) in first[..last].iter_mut().zip(arguments) {
            *f |= lent_place(a).is_none() && has_effects(a);
        }
    }
    first
}

/// The text already builds a value of its own.
fn builds_value(text: &str) -> bool {
    text.starts_with("format!(")
        || text.starts_with('{')
        || [".clone()", ".to_string()", ".to_owned()", ".to_vec()"]
            .iter()
            .any(|s| text.ends_with(s))
}

fn unparenthesized(text: &str) -> &str {
    let mut text = text.trim();
    while crate::ir::coercion::parens_wrap_whole(text) {
        text = text[1..text.len() - 1].trim();
    }
    text
}

/// A value the temporary owns, from the text of a place or of a reference.
fn owned_copy(text: &str) -> String {
    if builds_value(text) {
        text.to_string()
    } else if text
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
    {
        format!("{text}.to_owned()")
    } else {
        format!("({text}).to_owned()")
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// Move every argument that reads a place the call lends into a temporary of `with_call_temps`, and leave the
    /// temporary's name in `args`. `by_ref` says whether the callee's parameter at a position is a shared Rust
    /// reference: the callee then borrows a copy taken at the call.
    pub(in crate::codegen::rust) fn evaluate_lent_reads_first(
        &mut self,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        args: &mut [String],
        by_ref: impl Fn(&Self, usize) -> bool,
    ) {
        if args.len() != arguments.len() || !arguments.iter().any(|(_, a)| lent_place(a).is_some())
        {
            return;
        }
        for (i, first) in evaluated_first(arguments).into_iter().enumerate() {
            if !first {
                continue;
            }
            let name = format!("__wj_arg{i}");
            let shared = args[i].strip_prefix('&').filter(|t| !t.starts_with("mut "));
            let (value, pass) = match shared {
                Some(inner) => (owned_copy(inner), format!("&{name}")),
                None if lent_place(arguments[i].1).is_none() && by_ref(self, i) => {
                    (owned_copy(&args[i]), format!("&{name}"))
                }
                None => (unparenthesized(&args[i]).to_string(), name.clone()),
            };
            self.idiom
                .call_temps
                .push_str(&format!("let {name} = {value}; "));
            args[i] = pass;
        }
    }

    /// `evaluate_lent_reads_first` for a call of a free or associated function.
    pub(in crate::codegen::rust) fn evaluate_call_reads_first(
        &mut self,
        callee: &str,
        sig: Option<&FunctionSignature>,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        args: &mut [String],
    ) {
        self.evaluate_lent_reads_first(arguments, args, |g, i| {
            g.free_call_arg_expects_shared_borrow(callee, sig, i)
        });
    }

    /// `evaluate_lent_reads_first` for a method call.
    pub(in crate::codegen::rust) fn evaluate_method_reads_first(
        &mut self,
        sig: &Option<FunctionSignature>,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        args: &mut [String],
    ) {
        self.evaluate_lent_reads_first(arguments, args, |g, i| {
            sig.as_ref()
                .is_some_and(|s| g.ir_sig_arg_expects_shared_borrow(s, i))
        });
    }

    /// Generate one call and put the temporaries of its own arguments in front of it.
    pub(in crate::codegen::rust) fn with_call_temps(
        &mut self,
        call: impl FnOnce(&mut Self) -> String,
    ) -> String {
        let outer = std::mem::take(&mut self.idiom.call_temps);
        let text = call(self);
        let temps = std::mem::replace(&mut self.idiom.call_temps, outer);
        if temps.is_empty() {
            text
        } else {
            format!("{{ {temps}{text} }}")
        }
    }

    /// An operation whose text starts with such a block (`{ .. } + 1`) is parenthesized: at the start of a statement
    /// Rust would end the statement at the block.
    pub(in crate::codegen::rust) fn starting_with_call_block(text: String) -> String {
        if text.starts_with("{ let __wj_arg") {
            format!("({text})")
        } else {
            text
        }
    }
}
