//! `x as T` between integers (SPEC-NUM-010): a value `T` cannot hold stops the program. Rust's `as` would cut it, so a
//! conversion that can lose a value is printed `wj_as!(x, T)`. It stays a plain `as` where every value fits, by the
//! types or by the range the expression stays in (`x & 255`), and where there is nothing to lose (floats, `bool`).

use super::{
    string_analysis::strip_enclosing_parens, type_classification_utilities::is_float_type,
    CodeGenerator,
};
use crate::parser::{Expression, Type};
use crate::type_inference::int_conversion_table::{is_lossless, written_name, IntWidth};
use crate::type_inference::int_values::{bounds, constant, fits, width};

/// `wj_as!(x, T)` converts an integer. `wj_as!(? x, T)` converts a value whose type was not known when the code was
/// generated: an integer, a `char` and an enum value are checked, a float goes to the nearest value as `as` does it.
const MACRO: &str = r#"#[allow(unused_macros)]
macro_rules! wj_as {
    ($n:expr, i64) => { wj_as!(@ $n, i64, "int") };
    ($n:expr, $t:ident) => { wj_as!(@ $n, $t, stringify!($t)) };
    (@ $n:expr, $t:ident, $to:expr) => { match $n { wj_n => match <$t as std::convert::TryFrom<_>>::try_from(wj_n) { Ok(wj_v) => wj_v, Err(_) => panic!("{} does not fit in `{}`", wj_n, $to) } } };
}
"#;

/// The rule for `wj_as!(? x, T)`, for a file that has one.
const UNKNOWN: &str = r#"    (? $n:expr, $t:ident) => { match $n { wj_n => {
        let wj_float = matches!(std::any::type_name_of_val(&wj_n), "f64" | "f32");
        let wj_n = wj_n as i128;
        let wj_n = if wj_float { wj_n.clamp(<$t>::MIN as i128, <$t>::MAX as i128) } else { wj_n };
        wj_as!(wj_n, $t)
    } } };
"#;

impl<'ast> CodeGenerator<'ast> {
    /// The checked conversion of `operand`, the code of `expr`; `None` when a plain `as` cannot lose anything.
    pub(in crate::codegen::rust) fn checked_cast(
        &self,
        expr: &Expression<'ast>,
        operand: &str,
        to: &Type,
        wrapping: bool,
    ) -> Option<String> {
        let to_width = width(to)?;
        // a constant is checked before any code is generated
        if wrapping || constant(expr, &|_| None).is_some() {
            return None;
        }
        let from = self.infer_expression_type(expr);
        let mut operand = operand.to_string();
        let mut known = true;
        match from.as_ref().map(|t| match t {
            Type::Reference(t) | Type::MutableReference(t) => t,
            t => t,
        }) {
            Some(Type::Bool) => return None,
            Some(t) if is_float_type(t) => return None,
            Some(Type::Custom(name)) if name == "char" => {
                if to_width.bits() >= 32 {
                    return None;
                }
                operand = format!("{operand} as u32");
            }
            Some(t) => match width(t) {
                Some(from) => {
                    let (low, high) = bounds(expr, from, &|e| self.is_measured(e));
                    if is_lossless(from, to_width) || (fits(low, to_width) && fits(high, to_width))
                    {
                        return None;
                    }
                }
                None if self.is_enum(t) => operand = format!("{operand} as i64"),
                None => known = false,
            },
            None => known = false,
        }
        let to = to_width.rust_name();
        if self.in_const_initializer {
            // `try_from` can't run at compile time; a failed `assert!` there refuses the build
            let fits = format!("wj_n >= {to}::MIN as i128 && wj_n <= {to}::MAX as i128");
            return Some(format!("{{ let wj_n = ({operand}) as i128; assert!({fits}, \"the value does not fit in `{}`\"); wj_n as {to} }}", written_name(to)));
        }
        let operand = strip_enclosing_parens(&operand).unwrap_or(&operand);
        Some(format!(
            "wj_as!({}{operand}, {to})",
            if known { "" } else { "? " }
        ))
    }

    /// A list or a text whose `usize` results are sizes, not elements.
    fn is_measured(&self, e: &Expression) -> bool {
        let mut t = self.infer_expression_type(e);
        while let Some(Type::Reference(inner) | Type::MutableReference(inner)) = t {
            t = Some(*inner);
        }
        match t {
            Some(Type::String) => true,
            Some(Type::Vec(item) | Type::Array(item, _)) => width(&item) != Some(IntWidth::Usize),
            _ => false,
        }
    }

    fn is_enum(&self, t: &Type) -> bool {
        let Type::Custom(name) = t else { return false };
        let base = crate::type_classification::type_name_leaf(name);
        self.enum_variant_types
            .unit_only(name, name, base)
            .is_some()
    }

    /// The macro, for a file whose code uses it.
    pub(in crate::codegen::rust) fn checked_cast_macro(body: &str) -> String {
        if body.contains("wj_as!(? ") {
            MACRO.replacen("wj_as {\n", &format!("wj_as {{\n{UNKNOWN}"), 1)
        } else if body.contains("wj_as!(") {
            MACRO.to_string()
        } else {
            String::new()
        }
    }
}
