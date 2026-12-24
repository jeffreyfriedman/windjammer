//! What the typed IR records: for every expression of a body its static type and, for a read of a place, what the read
//! does to the value; and what it is told before it starts ([`Solved`], [`ParamUses`]). Data only, no rule.

use super::value_type::ValueType;
use crate::parser::ast::core::Expression;
use crate::parser::ast::types::SourceLocation;
use std::collections::{BTreeMap, BTreeSet};

/// What a read does to the value it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Use {
    Shared,
    Changed,
    Moved,
    Copied,
}

/// What the numeric solver and the ownership passes decided about one function, in value terms. A key is a source
/// position (line, column); `copies` and `last_reads` hold node identities.
#[derive(Debug, Default)]
pub struct Solved {
    pub literals: BTreeMap<(usize, usize), ValueType>,
    pub locals: BTreeMap<String, ValueType>,
    pub reads: BTreeMap<(usize, usize), ValueType>,
    /// Index values stored at another width: where the conversion is, and the width it gives.
    pub conversions: BTreeMap<(usize, usize), ValueType>,
    /// The parameters the function shares or changes, and leaves with the caller.
    pub kept_by_caller: BTreeSet<String>,
    pub copies: BTreeSet<usize>,
    pub last_reads: BTreeSet<usize>,
}

/// What each function does to its parameters (`Shared`, `Changed`, or `Moved` when it keeps the value), by position,
/// a method's receiver first. Keyed `name` or `Type::name`.
pub type ParamUses = BTreeMap<String, Vec<Use>>;

#[derive(Debug, Clone)]
pub struct TypedExpr {
    /// The expression form, for the ratchet's report.
    pub form: &'static str,
    pub location: SourceLocation,
    pub ty: ValueType,
    /// The width the value is converted to where it is used, when that is not its own.
    pub converted_to: Option<ValueType>,
    /// `None` for a value that is not a read of a place, and where the callee is not known.
    pub usage: Option<Use>,
}

/// The typed expressions of a function body, by node identity.
pub type TypedBody = BTreeMap<usize, TypedExpr>;

pub fn node_id(e: &Expression<'_>) -> usize {
    e as *const Expression<'_> as *const () as usize
}

/// The name of an expression's form.
pub(super) fn form(e: &Expression<'_>) -> &'static str {
    match e {
        Expression::Literal { .. } => "literal",
        Expression::Identifier { .. } => "name",
        Expression::Binary { .. } => "binary",
        Expression::Unary { .. } => "unary",
        Expression::Call { .. } => "call",
        Expression::MethodCall { .. } => "method call",
        Expression::FieldAccess { .. } => "field",
        Expression::StructLiteral { .. } => "struct",
        Expression::MapLiteral { .. } => "map",
        Expression::Range { .. } => "range",
        Expression::Closure { .. } => "closure",
        Expression::Cast { .. } => "cast",
        Expression::Index { .. } => "index",
        Expression::Tuple { .. } => "tuple",
        Expression::Array { .. } => "list",
        Expression::MacroInvocation { .. } => "built-in",
        Expression::TryOp { .. } => "try",
        Expression::Await { .. } => "await",
        Expression::AsyncCall { .. } => "async",
        Expression::SpawnCall { .. } => "spawn",
        Expression::Scope { .. } => "scope",
        Expression::Select { .. } => "select",
        Expression::Block { .. } => "block",
    }
}
