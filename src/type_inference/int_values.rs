//! What is known about an integer before the program runs: the range of a width, the value of a constant expression, the
//! range an expression stays in. `wj check` refuses constants by it, and the backends leave out checks it proves needless.

use super::int_conversion_table::IntWidth;
use crate::parser::{BinaryOp, Expression, Literal, Type, UnaryOp};

pub(crate) fn peel(t: &Type) -> &Type {
    match t {
        Type::Reference(inner) | Type::MutableReference(inner) => peel(inner),
        t => t,
    }
}

/// The width of an integer type (`int` is `i64`), through references.
pub(crate) fn width(t: &Type) -> Option<IntWidth> {
    match peel(t) {
        Type::Int => Some(IntWidth::I64),
        Type::Int32 => Some(IntWidth::I32),
        Type::Uint => Some(IntWidth::U64),
        Type::Custom(name) => IntWidth::from_name(name),
        _ => None,
    }
}

/// Smallest and largest value of a width. `u128` ends where `i128` does: no constant here is larger.
pub(crate) fn range(w: IntWidth) -> (i128, i128) {
    match (w.is_signed(), w.bits()) {
        (true, 128) => (i128::MIN, i128::MAX),
        (false, 128) => (0, i128::MAX),
        (true, bits) => (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1),
        (false, bits) => (0, (1i128 << bits) - 1),
    }
}

pub(crate) fn fits(value: i128, w: IntWidth) -> bool {
    let (low, high) = range(w);
    (low..=high).contains(&value)
}

/// The value of `e` when it is a constant: numbers, arithmetic on them, conversions, and the names `named` knows.
pub(crate) fn constant(e: &Expression<'_>, named: &dyn Fn(&str) -> Option<i128>) -> Option<i128> {
    let of = |e: &Expression<'_>| constant(e, named);
    match e {
        Expression::Literal { value, .. } => match value {
            // the lexer keeps a number from 2^63 up as the `i64` with its bits
            Literal::Int(n) | Literal::IntSuffixed(n, _) => Some(if *n < 0 {
                i128::from(n.cast_unsigned())
            } else {
                i128::from(*n)
            }),
            Literal::Wide(n) => i128::try_from(*n).ok(),
            _ => None,
        },
        Expression::Identifier { name, .. } => limit(name).or_else(|| named(name)),
        Expression::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => of(operand)?.checked_neg(),
        Expression::Cast {
            expr,
            type_,
            wrapping: false,
            ..
        } => of(expr).filter(|n| width(type_).is_some_and(|w| fits(*n, w))),
        Expression::Binary {
            left, op, right, ..
        } => {
            let (a, b) = (of(left)?, of(right)?);
            match op {
                BinaryOp::Add => a.checked_add(b),
                BinaryOp::Sub => a.checked_sub(b),
                BinaryOp::Mul => a.checked_mul(b),
                BinaryOp::Div => a.checked_div(b),
                BinaryOp::Mod => a.checked_rem(b),
                BinaryOp::BitAnd => Some(a & b),
                BinaryOp::BitOr => Some(a | b),
                BinaryOp::BitXor => Some(a ^ b),
                BinaryOp::Shr => a.checked_shr(u32::try_from(b).ok()?),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The range the integer `e`, of width `w`, stays in whatever the program does. An operation that would leave `w` stops
/// the program, so its result is inside `w` too. `measured` says whether an expression is a list or a text, which has
/// no element that is a `usize`: a `usize` such a value gives without an argument is a size, and a size never passes
/// `isize::MAX`.
pub(crate) fn bounds(
    e: &Expression<'_>,
    w: IntWidth,
    measured: &dyn Fn(&Expression<'_>) -> bool,
) -> (i128, i128) {
    let all = range(w);
    let inside = |low: Option<i128>, high: Option<i128>| {
        (
            low.unwrap_or(all.0).max(all.0),
            high.unwrap_or(all.1).min(all.1),
        )
    };
    if let Some(n) = constant(e, &|_| None) {
        return (n, n);
    }
    match e {
        Expression::Binary {
            left, op, right, ..
        } => {
            let (l, r) = (bounds(left, w, measured), bounds(right, w, measured));
            let by = (r.0 == r.1).then_some(r.0);
            match (op, by) {
                (BinaryOp::BitAnd, Some(mask)) if mask >= 0 => (0, mask),
                (BinaryOp::BitAnd, _) if l.0 == l.1 && l.0 >= 0 => (0, l.0),
                (BinaryOp::Mod, Some(n)) if n > 0 => (if l.0 >= 0 { 0 } else { 1 - n }, n - 1),
                (BinaryOp::Div, Some(n)) if n > 0 => (l.0 / n, l.1 / n),
                (BinaryOp::Shr, Some(n)) if (0..127).contains(&n) => (l.0 >> n, l.1 >> n),
                (BinaryOp::Add, _) => inside(l.0.checked_add(r.0), l.1.checked_add(r.1)),
                (BinaryOp::Sub, _) => inside(l.0.checked_sub(r.1), l.1.checked_sub(r.0)),
                (BinaryOp::Mul, _) if l.0 >= 0 && r.0 >= 0 => {
                    inside(l.0.checked_mul(r.0), l.1.checked_mul(r.1))
                }
                _ => all,
            }
        }
        Expression::Cast { type_, .. } => width(type_).map_or(all, range),
        Expression::MethodCall {
            object, arguments, ..
        } if w == IntWidth::Usize && arguments.is_empty() && measured(object) => {
            (0, i128::from(i64::MAX))
        }
        _ => all,
    }
}

/// `u8::MAX`, `int::MIN`.
fn limit(name: &str) -> Option<i128> {
    let (ty, which) = name.rsplit_once("::")?;
    let w = IntWidth::from_name(ty).filter(|w| *w != IntWidth::U128)?;
    let (low, high) = range(w);
    [("MIN", low), ("MAX", high)]
        .into_iter()
        .find_map(|(name, end)| (name == which).then_some(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ends_of_a_width_fit_and_their_neighbours_do_not() {
        for w in [
            IntWidth::I8,
            IntWidth::U8,
            IntWidth::I32,
            IntWidth::U32,
            IntWidth::I64,
            IntWidth::U64,
            IntWidth::Usize,
        ] {
            let (low, high) = range(w);
            assert!(
                fits(low, w) && fits(high, w) && !fits(low - 1, w) && !fits(high + 1, w),
                "{w:?}"
            );
        }
        assert_eq!(
            (range(IntWidth::U8), range(IntWidth::I16)),
            ((0, 255), (-32768, 32767))
        );
    }

    fn of(text: &str, w: IntWidth) -> (i128, i128) {
        let source = format!("fn f() {{ {text} }}");
        let tokens = crate::lexer::Lexer::new(&source).tokenize_with_locations();
        let mut parser = crate::parser_impl::Parser::new(tokens);
        let program = parser.parse().expect("parse");
        let Some(crate::parser::Item::Function { decl, .. }) = program.items.first() else {
            panic!("{text}")
        };
        let Some(crate::parser::Statement::Expression { expr, .. }) = decl.body.first() else {
            panic!("{text}")
        };
        bounds(
            expr,
            w,
            &|e| matches!(e, Expression::Identifier { name, .. } if name == "xs"),
        )
    }

    #[test]
    fn a_mask_a_remainder_a_division_and_a_shift_bound_their_result() {
        let int = range(IntWidth::I64);
        assert_eq!(of("n & 255", IntWidth::I64), (0, 255));
        assert_eq!(of("n % 256", IntWidth::I64), (-255, 255));
        assert_eq!(of("n % 256", IntWidth::U64), (0, 255));
        assert_eq!(of("(n & 255) + 1", IntWidth::I64), (1, 256));
        assert_eq!(of("n >> 56", IntWidth::U64), (0, 255));
        assert_eq!(of("n + 1", IntWidth::I64), (int.0 + 1, int.1));
        assert_eq!(of("n & m", IntWidth::I64), int);
        assert_eq!(of("n % 0", IntWidth::I64), int);
        assert_eq!(of("n & -2", IntWidth::I64), int);
        assert_eq!(
            of("xs.len() - 1", IntWidth::Usize),
            (0, i128::from(i64::MAX) - 1)
        );
        // a method of the program's own can return anything
        assert_eq!(of("odd.len()", IntWidth::Usize), range(IntWidth::Usize));
        assert_eq!(of("xs.len()", IntWidth::I64), int);
    }
}
