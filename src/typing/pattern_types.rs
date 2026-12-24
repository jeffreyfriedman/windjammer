//! The names a pattern (of a `let`, a `match` arm, a loop or a closure's parameter) gives to a value and its parts, with
//! their types.

use super::declarations::Declarations;
use super::value_type::{opaque, ValueType, Why, Wrapper};
use crate::parser::ast::core::{EnumPatternBinding, Pattern};
use crate::parser::Type;

pub(super) type Names = Vec<(String, ValueType)>;

/// The names `pattern` binds in a value of type `ty`, in order.
pub(super) fn names_of(pattern: &Pattern<'_>, ty: &ValueType, d: &Declarations) -> Names {
    let mut out = Vec::new();
    bind(pattern, ty, d, &mut out);
    out
}

fn bind(pattern: &Pattern<'_>, ty: &ValueType, d: &Declarations, out: &mut Names) {
    match pattern {
        Pattern::Identifier(n) | Pattern::MutBinding(n) | Pattern::Ref(n) | Pattern::RefMut(n) => {
            // A bare variant (`Red =>`) binds nothing.
            if d.variant(n)
                .is_none_or(|(e, _)| !matches!(ty, ValueType::User(t, _) if t == e))
            {
                out.push((n.clone(), ty.clone()));
            }
        }
        Pattern::Reference(p) => bind(p, ty, d, out),
        Pattern::Tuple(ps) => {
            for (i, p) in ps.iter().enumerate() {
                bind(p, &tuple_part(ty, i, Why::NoRule), d, out);
            }
        }
        Pattern::Or(ps) => ps.iter().for_each(|p| bind(p, ty, d, out)),
        Pattern::EnumVariant(path, inner) => match inner {
            EnumPatternBinding::None | EnumPatternBinding::Wildcard => {}
            EnumPatternBinding::Single(n) => out.push((n.clone(), payload(path, ty, "0", d))),
            EnumPatternBinding::Tuple(ps) => {
                for (i, p) in ps.iter().enumerate() {
                    bind(p, &payload(path, ty, &i.to_string(), d), d, out);
                }
            }
            EnumPatternBinding::Struct(fs, _) => {
                for (n, p) in fs {
                    bind(p, &payload(path, ty, n, d), d, out);
                }
            }
        },
        Pattern::Wildcard | Pattern::Literal(_) | Pattern::Range { .. } => {}
    }
}

fn tuple_part(ty: &ValueType, i: usize, missing: Why) -> ValueType {
    match ty {
        ValueType::Tuple(ts) => ts.get(i).cloned().unwrap_or(opaque(missing)),
        other => opaque(other.opaque().unwrap_or(missing)),
    }
}

/// The type of field `name` of the variant (or struct) `path` names, in a value of type `ty`.
fn payload(path: &str, ty: &ValueType, name: &str, d: &Declarations) -> ValueType {
    if let Some(t) = Wrapper::named(path).and_then(|w| w.payload(ty)) {
        return t.clone();
    }
    match d.fields(path) {
        Some(f) => f.field(ty, name).unwrap_or(opaque(Why::Undeclared)),
        None => opaque(ty.opaque().unwrap_or(Why::Undeclared)),
    }
}

/// The type of a closure's parameter and the names it binds. The parser keeps the parameter as text: a name, `(a, b)`,
/// `&x`, or `x: int`.
pub(super) fn closure_parameter(
    text: &str,
    ty: &ValueType,
    read_type: &dyn Fn(&Type) -> ValueType,
) -> (ValueType, Names) {
    let text = text.trim().trim_start_matches('&').trim();
    if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        let parts = inner.split(',').enumerate();
        let names = parts
            .flat_map(|(i, part)| {
                closure_parameter(part, &tuple_part(ty, i, Why::Closure), read_type).1
            })
            .collect();
        return (ty.clone(), names);
    }
    let (name, declared) = match text.split_once(':') {
        Some((n, t)) => {
            let tokens = crate::lexer::Lexer::new(t).tokenize_with_locations();
            let declared = crate::parser_impl::Parser::new(tokens).parse_type();
            (n.trim(), declared.ok().map(|t| read_type(&t)))
        }
        None => (text, None),
    };
    let ty = declared.unwrap_or_else(|| ty.clone());
    let name = name.trim_start_matches("mut ").trim().to_string();
    (ty.clone(), vec![(name, ty)])
}
