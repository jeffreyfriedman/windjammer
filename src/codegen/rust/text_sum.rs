//! `+` on text. The language makes a new text and leaves both operands as they were. Rust's `+` takes an owned
//! `String` on the left and consumes it, so it is used only where nothing can read that value again: a temporary
//! (`n.to_string() + x`) or a local that isn't read again (`s = s + x`). Any other sum is a `format!`.

use crate::analyzer::spawn_capture::mentions;
use crate::codegen::rust::{string_analysis, CodeGenerator};
use crate::ir::numeric_defaults::node_id;
use crate::parser::{BinaryOp, Expression};

/// The operand a chain of `+` starts with.
fn leftmost<'e, 'ast>(expr: &'e Expression<'ast>) -> &'e Expression<'ast> {
    match expr {
        Expression::Binary { left, op: BinaryOp::Add, .. } => leftmost(left),
        _ => expr,
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// `left + right` is a text: an operand is a literal, a call that makes a text, or typed `string`.
    pub(in crate::codegen::rust) fn is_text_sum(&self, left: &Expression<'ast>, right: &Expression<'ast>) -> bool {
        let is_text = |e: &Expression<'ast>| {
            string_analysis::contains_string_literal(e)
                || string_analysis::expression_produces_string(e)
                || self.infer_expression_type(e).as_ref().is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
                || matches!(e, Expression::Identifier { name, .. }
                    if self.local_var_types.get(name).is_some_and(crate::codegen::rust::types::is_windjammer_text_type))
        };
        is_text(left) || is_text(right)
    }

    /// While the value of `s = s + x` is generated: that first `s`, by its node.
    pub(in crate::codegen::rust) fn note_appended_text(&mut self, target: &Expression<'ast>, value: &Expression<'ast>) {
        self.idiom.appended_text = match (target, leftmost(value)) {
            (Expression::Identifier { name, .. }, first @ Expression::Identifier { name: read, .. }) if name == read => {
                Some(node_id(first))
            }
            _ => None,
        };
    }

    /// The text a sum starts with can be handed to Rust's `+`: a temporary, an owned local read here for the last
    /// time, or the text the sum is assigned to when no later part reads it.
    pub(in crate::codegen::rust) fn text_sum_consumes_first(&self, left: &Expression<'ast>, rest: &[Expression<'ast>]) -> bool {
        let first = leftmost(left);
        if string_analysis::expression_produces_string(first) {
            return true;
        }
        let Expression::Identifier { name, .. } = first else { return false };
        let appended = self.idiom.appended_text == Some(node_id(first)) && !rest.iter().any(|e| mentions(name, e));
        let last_use = self.clone_facts.last_use_nodes.contains(&node_id(first))
            && self.binding_emits_owned_value(name)
            && !self.is_str_slice_local(first);
        appended || last_use
    }
}
