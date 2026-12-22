//! Whether two signatures have the same parameter shapes once references are peeled.

use super::normalize_signature_param_types;
use crate::analyzer::FunctionSignature;
use crate::parser::Type;

fn type_shape_eq(a: &Type, b: &Type) -> bool {
    let a = match a {
        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
        other => other,
    };
    let b = match b {
        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
        other => other,
    };
    let text = |n: &str| matches!(n, "str" | "String" | "string");
    match (a, b) {
        (Type::String, Type::String) => true,
        (Type::String, Type::Custom(n)) | (Type::Custom(n), Type::String) if text(n) => true,
        (Type::Custom(x), Type::Custom(y)) if text(x) && text(y) => true,
        (Type::Vec(x), Type::Vec(y)) => type_shape_eq(x, y),
        (Type::Parameterized(n, xs), Type::Parameterized(m, ys))
            if n == m && xs.len() == ys.len() =>
        {
            xs.iter().zip(ys.iter()).all(|(x, y)| type_shape_eq(x, y))
        }
        _ => a == b,
    }
}

fn signature_user_param_shapes(sig: &FunctionSignature) -> Vec<Type> {
    let raw = if !sig.formal_param_types.is_empty() {
        normalize_signature_param_types(&sig.formal_param_types)
    } else {
        normalize_signature_param_types(&sig.param_types)
    };
    if sig.has_self_receiver && !raw.is_empty() {
        raw.into_iter().skip(1).collect()
    } else {
        raw
    }
}

/// Same-suffix APIs with incompatible payloads (`join(string, string)` vs
/// `strings::join(Vec, str)`) are different functions — never first-shared-ref-wins.
pub(crate) fn signature_param_shapes_compatible(
    a: &FunctionSignature,
    b: &FunctionSignature,
) -> bool {
    let a = signature_user_param_shapes(a);
    let b = signature_user_param_shapes(b);
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| type_shape_eq(x, y))
}
