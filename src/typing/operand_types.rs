//! The type of a literal, and of a value made from two others: an operator's operands, or the ends of two branches.
//! Pure rules: they take types and give a type.

use super::value_type::{opaque, ValueType, Why, Width};
use crate::parser::ast::literals::Literal;
use crate::parser::ast::operators::BinaryOp;

/// A type, and whether only the number default gave it (an unsuffixed literal takes the other operand's type).
#[derive(Clone)]
pub(super) struct Found {
    pub(super) ty: ValueType,
    pub(super) default: bool,
}

impl Found {
    /// The value is dropped: a statement gives nothing, unless it does not finish.
    pub(super) fn unit(self) -> Found {
        ValueType::Unit.into()
    }

    /// Something else can still say more about it: a number default, or a part no use fixed yet.
    pub(super) fn is_open(&self) -> bool {
        self.default || self.ty.opaque().is_some()
    }
}

impl From<ValueType> for Found {
    fn from(ty: ValueType) -> Found {
        Found { ty, default: false }
    }
}

/// A literal has the type its context wants, else the width the numeric solver gave it, else the default.
pub(super) fn literal(
    value: &Literal,
    solved: Option<&ValueType>,
    want: Option<&ValueType>,
) -> Found {
    let float = matches!(value, Literal::Float(_));
    let fits = |t: &&ValueType| {
        matches!(
            (t, float),
            (ValueType::Int { .. }, false) | (ValueType::Float { .. }, _)
        )
    };
    match value {
        Literal::Bool(_) => ValueType::Bool.into(),
        Literal::Char(_) => ValueType::Char.into(),
        Literal::String(_) => ValueType::Text.into(),
        Literal::IntSuffixed(_, suffix) => ValueType::number(suffix)
            .unwrap_or(opaque(Why::NoRule))
            .into(),
        Literal::Int(_) | Literal::Float(_) | Literal::Wide(_) => {
            match want.filter(fits).or(solved.filter(fits)) {
                Some(t) => t.clone().into(),
                None => Found {
                    ty: if float {
                        ValueType::FLOAT
                    } else {
                        ValueType::INT
                    },
                    default: true,
                },
            }
        }
    }
}

/// The type of a value that comes from one of two branches.
pub(super) fn join(a: Found, b: Found) -> Found {
    if a.ty == ValueType::Unit || b.ty == ValueType::Unit {
        // Branches run for what they do; a value one of them ends in is dropped.
        let never = a.ty == ValueType::Never && b.ty == ValueType::Never;
        return if never { a } else { ValueType::Unit.into() };
    }
    match a.ty.merge(&b.ty) {
        Some(ty) => Found {
            ty,
            default: a.default && b.default,
        },
        None if a.default => b,
        None if b.default => a,
        None => opaque(Why::Mismatch).into(),
    }
}

/// The value of an arithmetic operator on two core values.
pub(super) fn arithmetic(a: Found, b: Found) -> Found {
    let index = |t: &ValueType| {
        matches!(
            t,
            ValueType::Int {
                width: Width::Index,
                ..
            }
        )
    };
    match (&a.ty, &b.ty) {
        // An index value beside an integer of another width is converted to it (ADR-0028).
        (ValueType::Int { .. }, ValueType::Int { .. }) if index(&a.ty) && a.ty != b.ty => b,
        (ValueType::Int { .. }, ValueType::Int { .. }) if index(&b.ty) => a,
        // An integer beside a float is converted to it.
        (ValueType::Int { .. }, ValueType::Float { .. }) => b,
        (ValueType::Float { .. }, ValueType::Int { .. }) => a,
        _ => match a.ty.merge(&b.ty) {
            Some(ty) => Found {
                ty,
                default: a.default && b.default,
            },
            None => opaque(Why::Mismatch).into(),
        },
    }
}

/// The method a user type implements for an arithmetic operator.
pub(super) fn operator_method(op: BinaryOp) -> Option<&'static str> {
    Some(match op {
        BinaryOp::Add => "add",
        BinaryOp::Sub => "sub",
        BinaryOp::Mul => "mul",
        BinaryOp::Div => "div",
        BinaryOp::Mod => "rem",
        BinaryOp::BitAnd => "bitand",
        BinaryOp::BitOr => "bitor",
        BinaryOp::BitXor => "bitxor",
        _ => return None,
    })
}
