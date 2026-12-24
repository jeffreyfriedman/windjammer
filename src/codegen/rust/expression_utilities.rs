//! Expression Utilities
//!
//! Shared helper functions for expression and argument code generation.
//! These are pure functions with no state dependencies on CodeGenerator.

use crate::parser::{Expression, Parameter, Type, UnaryOp};
use std::collections::HashSet;

/// Strip a leading `&ident` for collection key lookups so call-site coercion re-adds `&` only when needed.
/// Parser emits `obj.method(args)` as `Call { function: FieldAccess(obj, method), args }`.
///
/// Ownership/borrow decisions require `sig` + `receiver_type`; when `sig` is absent, no strip occurs.
pub fn strip_unary_ref_for_collection_key_arg<'a>(
    param_idx: usize,
    arg: &'a Expression<'a>,
    sig: Option<&crate::analyzer::FunctionSignature>,
    receiver_type: Option<&str>,
) -> &'a Expression<'a> {
    let should_strip = sig.is_some_and(|s| {
        super::stdlib_method_traits::is_collection_key_lookup(s, param_idx, receiver_type)
    });
    if !should_strip {
        return arg;
    }
    if let Expression::Unary {
        op: UnaryOp::Ref,
        operand,
        ..
    } = arg
    {
        if matches!(&**operand, Expression::Identifier { .. }) {
            return operand;
        }
    }
    arg
}

/// Add `*` dereference prefix for comparison operands when needed.
/// Wraps binary expressions in parentheses before dereferencing.
pub fn star_for_deref_compare(expr: &Expression, s: &str) -> String {
    if s.starts_with('*') {
        return s.to_string();
    }
    let inner = if matches!(expr, Expression::Binary { .. }) {
        format!("({})", s)
    } else {
        s.to_string()
    };
    format!("*{}", inner)
}

/// Strip trailing `.clone()` from a generated argument string.
/// Used when the destination parameter is borrowed and doesn't need an owned copy.
pub fn strip_trailing_clone(arg_str: &mut String) {
    if arg_str.ends_with(".clone()") {
        arg_str.truncate(arg_str.len() - 8);
    }
}

/// Collapse `expr.clone().clone()` (and longer chains) to a single `.clone()`.
/// Call-site ownership + auto-clone can each append `.clone()` once.
pub fn collapse_redundant_clones(arg_str: &mut String) {
    while arg_str.ends_with(".clone().clone()") {
        arg_str.truncate(arg_str.len() - 8);
    }
}

/// True when prefix `&` would bind to the first sub-expression only (e.g. `&a + b`).
fn expr_needs_borrow_parentheses(expr_str: &str) -> bool {
    let t = expr_str.trim();
    if t.starts_with('(') {
        // `(a + b)` is one operand, `(a + b) * k` is not
        return has_operator_outside_brackets(t);
    }
    if t.starts_with("move ||") || t.starts_with("||") {
        return true;
    }
    [
        " + ", " - ", " * ", " / ", " % ", " == ", " != ", " < ", " > ", " <= ", " >= ", " && ",
        " as ",
    ]
    .iter()
    .any(|op| t.contains(op))
        || (!t.starts_with("move ||") && !t.starts_with("||") && t.contains(" || "))
}

/// Does an operator of `expr` stand outside of its brackets and text literals (`(a + b) * k`, `x.at as f64`), so that a
/// prefix in front of `expr` would apply to the first operand alone?
fn has_operator_outside_brackets(expr: &str) -> bool {
    const OPERATORS: &str = "+ - * / % == != < > <= >= && || & | ^ << >> as";
    let (mut depth, mut in_text, mut escaped) = (0i32, false, false);
    // `'"'` opens no text and `'('` no bracket
    let characters = ["'\"'", "'\\\"'", "'('", "')'", "'['", "']'", "'{'", "'}'"];
    let expr = characters.iter().fold(expr.to_string(), |e, c| e.replace(c, "' '"));
    for (i, c) in expr.char_indices() {
        if in_text {
            in_text = escaped || c != '"';
            escaped = c == '\\' && !escaped;
            continue;
        }
        match c {
            '"' => in_text = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ' ' if depth == 0 => {
                let word = expr[i + 1..].split(' ').next().unwrap_or("");
                if !word.is_empty() && OPERATORS.split(' ').any(|o| o == word) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// `&expr`, with brackets where the borrow would apply to the first operand of `expr` alone.
pub fn shared_borrow(expr: &str) -> String {
    if expr_needs_borrow_parentheses(expr) || has_operator_outside_brackets(expr) {
        format!("&({expr})")
    } else {
        format!("&{expr}")
    }
}

/// True when `expr_str` is a Rust string literal (`"…"`, `r"…"`, `r#"…"#`).
/// Literals are already `&str`; prefixing `&` yields `&&str`.
pub fn is_rust_string_literal_text(expr_str: &str) -> bool {
    expr_str.starts_with('"') || expr_str.starts_with("r\"") || expr_str.starts_with("r#\"")
}

/// True when `expr_str` is a Rust char literal (`'…'`).
/// Char is Copy and implements `Pattern` by value; prefixing `&` yields `&char` (E0277).
pub fn is_rust_char_literal_text(expr_str: &str) -> bool {
    let t = expr_str.trim();
    t.len() >= 3 && t.starts_with('\'') && t.ends_with('\'')
}

/// Prefix shared borrow on generated Rust, parenthesizing compound expressions.
pub fn apply_shared_borrow_prefix(expr_str: &mut String) {
    let t = expr_str.trim();
    if t.starts_with("move ||") || t.starts_with("||") || (t.starts_with('|') && t.contains('|')) {
        return;
    }
    if expr_str.starts_with('&') && !expr_str.starts_with("&&") {
        return;
    }
    // String literals are already `&str` — never emit `&"…"`.
    if is_rust_string_literal_text(expr_str) {
        return;
    }
    // P3.402: char literals must stay bare for Pattern (`split('.')`).
    if is_rust_char_literal_text(expr_str) {
        return;
    }
    // Owned values from clone/to_string deref-coerce into shared-ref formals.
    if expr_str.ends_with(".clone()")
        || expr_str.ends_with(".to_string()")
        || expr_str.ends_with(".to_owned()")
    {
        return;
    }
    *expr_str = shared_borrow(expr_str);
}

/// Strip leading Rust borrow prefixes without turning `&mut x` into the invalid `mut x`.
pub fn borrow_base_expr(expr_str: &str) -> &str {
    if let Some(rest) = expr_str.strip_prefix("&mut ") {
        return rest;
    }
    if let Some(rest) = expr_str.strip_prefix('&') {
        return rest;
    }
    if let Some(rest) = expr_str.strip_prefix("mut ") {
        return rest;
    }
    expr_str
}

/// Prefix `&mut` for a call-site lvalue. Strips trailing `.clone()` first so we never
// emit `&mut binding.clone()` temps.
pub fn apply_mut_borrow_prefix(expr_str: &mut String) {
    if expr_str.starts_with("&mut ") {
        sanitize_mut_borrow_clone_temp(expr_str);
        return;
    }
    strip_trailing_clone(expr_str);
    let base = borrow_base_expr(expr_str);
    *expr_str = format!("&mut {base}");
}

// Rewrite illegal `&mut place.clone()` → `&mut place`.
pub fn sanitize_mut_borrow_clone_temp(expr_str: &mut String) {
    if let Some(place) = expr_str.strip_prefix("&mut ") {
        if place.ends_with(".clone()") {
            let mut place = place.to_string();
            strip_trailing_clone(&mut place);
            *expr_str = format!("&mut {place}");
        }
    }
}

// Rewrite illegal `expr as T.clone()` → `(expr as T).clone()`.
///
/// Rust parses `as` tighter than method call, so a naive `{cast}.clone()` append
/// attaches `.clone()` to the type name. Call this as a terminal sanitize.
///
// Copy scalar casts (`as i32` / `as usize` / …) never keep `.clone()`.
///
/// P3.683: must not treat nested casts inside indexing (`out[(j as usize)].clone()`)
/// as scalar-cast clones — that wrongly peels the Index element clone (E0507).
pub fn sanitize_cast_trailing_clone(expr: &str) -> String {
    let t = expr.trim();
    if !t.ends_with(".clone()") || !t.contains(" as ") {
        return t.to_string();
    }
    let without_clone = t.trim_end_matches(".clone()").trim();
    if is_copy_scalar_numeric_cast(without_clone) {
        if without_clone.starts_with('(') {
            return without_clone.to_string();
        }
        return format!("({without_clone})");
    }
    if t.contains(").clone()") {
        // Already parenthesized cast clone, or other `(…).clone()`.
        return t.to_string();
    }
    // Outer cast only (`n as T` / `(a + b) as T`). Nested casts inside Index
    // (`out[(j as usize)]`) must keep `.clone()` untouched (P3.683).
    if is_outer_as_cast(without_clone) && !without_clone.ends_with(')') {
        if is_copy_scalar_numeric_cast(without_clone) {
            return format!("({without_clone})");
        }
        return format!("({without_clone}).clone()");
    }
    t.to_string()
}

/// True when the outermost form is `… as Type` (not a cast nested in Index/call).
fn is_outer_as_cast(expr: &str) -> bool {
    let t = peel_balanced_outer_parens(expr.trim());
    let Some(idx) = t.rfind(" as ") else {
        return false;
    };
    let rhs = t[idx + 4..].trim();
    !rhs.is_empty()
        && rhs
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

const COPY_SCALAR_CAST_TYPES: &[&str] = &[
    "i32", "i64", "u32", "u64", "usize", "isize", "f32", "f64", "bool", "u8", "i8", "u16", "i16",
];

/// Peel balanced outer `(…)` layers. Stops when parens are not a matching wrapper.
fn peel_balanced_outer_parens(expr: &str) -> &str {
    let mut t = expr.trim();
    while t.starts_with('(') && t.ends_with(')') {
        let inner = &t[1..t.len() - 1];
        let mut depth = 0i32;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        balanced = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !balanced || depth != 0 {
            break;
        }
        t = inner.trim();
    }
    t
}

/// True when `expr` is a numeric/`bool` cast whose result is always Copy.
///
/// Only outermost casts count: `n as usize` / `(n as i32)` yes;
/// `out[(j as usize)]` no (cast is nested inside Index — P3.683).
pub fn is_copy_scalar_numeric_cast(expr: &str) -> bool {
    let t = peel_balanced_outer_parens(expr.trim());
    for ty in COPY_SCALAR_CAST_TYPES {
        let suffix = format!(" as {ty}");
        if let Some(prefix) = t.strip_suffix(suffix.as_str()) {
            if !prefix.trim_end().is_empty() {
                return true;
            }
        }
    }
    false
}

/// Append `.clone()` for owned pass, parenthesizing casts/compounds.
///
/// `x as T.clone()` is illegal Rust (`as` binds tighter than method call). Always
// emit `(x as T).clone()` when `as` is present.
///
// never clone a Copy scalar cast — `(x as i32)` is already pass-by-value.
// True for unit constructors that must never grow `.clone()`.
pub fn is_unit_constructor_rust_text(expr: &str) -> bool {
    let t = expr.trim();
    t == "None" || t == "true" || t == "false" || t.ends_with("::None") || t.ends_with(".None")
}

/// Peel spurious `.clone()` from unit constructors / already-Copy text.
pub fn strip_unit_constructor_clone(expr: &str) -> String {
    let t = expr.trim();
    if let Some(base) = t.strip_suffix(".clone()") {
        if is_unit_constructor_rust_text(base) {
            return base.trim().to_string();
        }
    }
    t.to_string()
}

pub fn append_rust_clone(expr: &str) -> String {
    let t = expr.trim();
    // unit keywords / `Value::None` are constructors — never `.clone()`.
    if is_unit_constructor_rust_text(t) {
        return t.to_string();
    }
    // Never `&mut place.clone()` — mut places are lvalues.
    if t.starts_with("&mut ") {
        return t.to_string();
    }
    // Shared-borrow prefix + `.clone()` is `&x.clone()` (borrow-of-clone). Owned
    // formals want `x.clone()`; shared-ref formals peel via `rust_shared_borrow`.
    // Never emit `&x.clone()` here (Connection reuse).
    if t.starts_with('&') {
        return append_rust_clone(borrow_base_expr(t));
    }
    // IR Deref of `&Copy` yields `*binding` (owned Copy). Appending `.clone()` would
    // produce `*binding.clone()` (collision2d match payloads) — E0614 / noise.
    // Non-Copy `&T` uses CoercionKind::Clone, not Deref, so this never drops a needed clone.
    if t.starts_with('*') {
        return t.to_string();
    }
    if is_copy_scalar_numeric_cast(t) {
        return t.to_string();
    }
    if t.ends_with(".clone()") || t.ends_with(".to_string()") || t.ends_with(".to_owned()") {
        return sanitize_cast_trailing_clone(t);
    }
    if t.contains("std::mem::take(") {
        return t.to_string();
    }
    if expr_needs_borrow_parentheses(t) || (t.contains(" as ") && !t.starts_with('(')) {
        format!("({t}).clone()")
    } else {
        format!("{t}.clone()")
    }
}

/// Convert a borrowed/mut-borrowed call arg into an owned value for an owned formal.
/// Avoids `key.clone().clone()` when the arg is already cloned.
pub fn coerce_borrowed_arg_to_owned(expr_str: &str) -> String {
    let base = borrow_base_expr(expr_str);
    if base.ends_with(".clone()") {
        base.to_string()
    } else {
        append_rust_clone(base)
    }
}

/// Strip a single shared borrow (`&T`), never mutilating `&mut T` into `mut T`.
pub fn strip_shared_borrow_prefix(expr_str: &str) -> String {
    if let Some(rest) = expr_str.strip_prefix("&mut ") {
        return rest.to_string();
    }
    if let Some(rest) = expr_str.strip_prefix('&') {
        return rest.to_string();
    }
    expr_str.to_string()
}

/// Check whether an identifier is already a `&mut` reference, either through
/// explicit declaration (`param: &mut T`) or through ownership inference.
pub fn is_identifier_already_mut_ref(
    arg: &Expression,
    current_function_params: &[Parameter],
    inferred_mut_borrowed_params: &HashSet<String>,
) -> bool {
    if let Expression::Identifier { name, .. } = arg {
        let explicit_mut_ref = current_function_params
            .iter()
            .any(|param| param.name == *name && matches!(&param.type_, Type::MutableReference(_)));
        let inferred_mut_ref = inferred_mut_borrowed_params.contains(name.as_str());
        explicit_mut_ref || inferred_mut_ref
    } else {
        false
    }
}

/// Apply `&mut` coercion to an argument string when the callee expects MutBorrowed.
/// Strips trailing `.clone()` and lone `&` before applying `&mut`.
/// Returns `true` if coercion was applied.
pub fn apply_mut_borrow_coercion(
    arg: &Expression,
    arg_str: &mut String,
    current_function_params: &[Parameter],
    inferred_mut_borrowed_params: &HashSet<String>,
    callee_requires_mut: bool,
) -> bool {
    if super::expression_helpers::is_reference_expression(arg) {
        return false;
    }
    if is_identifier_already_mut_ref(arg, current_function_params, inferred_mut_borrowed_params) {
        // Reborrow of an existing `&mut` binding — strip spurious `.clone()` from
        // auto-clone / owned-context lowering inside loop bodies.
        // Also peel a stale shared `&` from IR Ref (`&csr` → `&&mut T`, E0308).
        strip_trailing_clone(arg_str);
        *arg_str = borrow_base_expr(arg_str).to_string();
        return false;
    }
    // Owned non-mut parameters cannot be `&mut` coerced (E0596). Downgrade to shared borrow
    // when the callee signature was over-inferred as MutBorrowed (read-only field/index chains).
    if let Expression::Identifier { name, .. } = arg {
        let is_owned_non_mut_param = current_function_params.iter().any(|p| {
            p.name == *name
                && !matches!(&p.type_, Type::Reference(_) | Type::MutableReference(_))
                && !inferred_mut_borrowed_params.contains(name)
        });
        if is_owned_non_mut_param && !callee_requires_mut {
            if !arg_str.starts_with('&') {
                super::rust_coercion_rules::Coercion::Borrow.apply(arg_str);
            }
            return true;
        }
    }
    strip_trailing_clone(arg_str);
    if arg_str.starts_with('&') && !arg_str.starts_with("&mut ") {
        *arg_str = arg_str[1..].to_string();
    }
    super::rust_coercion_rules::Coercion::BorrowMut.apply(arg_str);
    true
}

/// Whether `arg` can receive `&mut` at a call site (lvalues: identifiers, fields, indices).
pub fn arg_supports_mut_borrow_coercion(arg: &Expression) -> bool {
    matches!(
        arg,
        Expression::Identifier { .. } | Expression::FieldAccess { .. } | Expression::Index { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_borrow_parenthesizes_string_concat() {
        let mut s = "prev_hash_hex + &canonical_payload".to_string();
        apply_shared_borrow_prefix(&mut s);
        assert_eq!(s, "&(prev_hash_hex + &canonical_payload)");
    }

    #[test]
    fn a_shared_borrow_covers_the_whole_expression() {
        for compound in ["a.at * k", "(a + b) * k", "(a.at) as f64", "bits & 7", "a << 2", "n as f64 * 2.0"] {
            assert_eq!(shared_borrow(compound), format!("&({compound})"));
        }
        for compound in ["(\"(\") + tail", "f('\"') + n", "f('(') * n"] {
            assert_eq!(shared_borrow(compound), format!("&({compound})"));
        }
        for operand in ["(a + b)", "a.at", "f(a, b)", "xs[i]", "\"a\"", "Some(3)", "(a, b)"] {
            assert_eq!(shared_borrow(operand), format!("&{operand}"));
        }
    }

    #[test]
    fn shared_borrow_leaves_simple_identifiers_unwrapped() {
        let mut s = "tenant_slug".to_string();
        apply_shared_borrow_prefix(&mut s);
        assert_eq!(s, "&tenant_slug");
    }

    #[test]
    fn shared_borrow_skips_string_literals() {
        let mut s = r#""</div>""#.to_string();
        apply_shared_borrow_prefix(&mut s);
        assert_eq!(s, r#""</div>""#);
        assert!(is_rust_string_literal_text(r#""hi""#));
        assert!(is_rust_string_literal_text(r#"r"raw""#));
    }

    #[test]
    fn unit_constructor_never_gets_clone() {
        assert_eq!(append_rust_clone("None"), "None");
        assert_eq!(append_rust_clone("Value::None"), "Value::None");
        assert_eq!(strip_unit_constructor_clone("None.clone()"), "None");
        assert_eq!(
            strip_unit_constructor_clone("Value::None.clone()"),
            "Value::None"
        );
    }

    #[test]
    fn append_rust_clone_parenthesizes_casts() {
        // Copy scalar casts must not grow `.clone()`.
        assert_eq!(append_rust_clone("n as usize"), "n as usize");
        assert_eq!(append_rust_clone("(n as i32)"), "(n as i32)");
        assert_eq!(append_rust_clone("n"), "n.clone()");
        assert_eq!(append_rust_clone("n.clone()"), "n.clone()");
        assert_eq!(
            append_rust_clone("*w1"),
            "*w1",
            "never *w1.clone() after IR Deref of &Copy match payload"
        );
        assert_eq!(
            append_rust_clone("&conn"),
            "conn.clone()",
            "never emit &x.clone() — owned path wants x.clone(); shared-ref peels later"
        );
        assert_eq!(coerce_borrowed_arg_to_owned("n as usize"), "n as usize");
        assert_eq!(
            sanitize_cast_trailing_clone("n as usize.clone()"),
            "(n as usize)"
        );
        assert_eq!(
            sanitize_cast_trailing_clone("(n as i32).clone()"),
            "(n as i32)"
        );
        // P3.683: nested index cast must keep the element `.clone()`.
        assert_eq!(
            sanitize_cast_trailing_clone("out[(j as usize)].clone()"),
            "out[(j as usize)].clone()"
        );
        assert!(
            !is_copy_scalar_numeric_cast("out[(j as usize)]"),
            "Index with cast index is not a scalar cast"
        );
        assert!(is_copy_scalar_numeric_cast("j as usize"));
        assert!(is_copy_scalar_numeric_cast("(j as usize)"));
    }

    #[test]
    fn apply_mut_borrow_prefix_strips_clone_temp() {
        let mut s = "data.clone()".to_string();
        apply_mut_borrow_prefix(&mut s);
        assert_eq!(s, "&mut data");

        let mut already = "&mut data.clone()".to_string();
        apply_mut_borrow_prefix(&mut already);
        assert_eq!(already, "&mut data");
    }

    #[test]
    fn sanitize_mut_borrow_clone_temp_rewrites_illegal_temp() {
        let mut s = "&mut quads.clone()".to_string();
        sanitize_mut_borrow_clone_temp(&mut s);
        assert_eq!(s, "&mut quads");
        sanitize_mut_borrow_clone_temp(&mut s);
        assert_eq!(s, "&mut quads");
    }
}

/// A string literal expression (`"a"`): `&str`, never an owned `String`.
pub fn is_string_literal(e: &Expression) -> bool {
    matches!(e, Expression::Literal { value: crate::parser::Literal::String(_), .. })
}

/// Replace `from` (which starts with a binding name) only where the name is the whole binding, not the tail of
/// a longer identifier or a field path (`self.rooms.clone()` for a parameter `s` stays as it is).
pub fn replace_whole_binding(haystack: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(haystack.len());
    let mut rest = haystack;
    while let Some(i) = rest.find(from) {
        let prev = rest[..i].chars().last().or_else(|| out.chars().last());
        let whole = !prev.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
        out.push_str(&rest[..i]);
        out.push_str(if whole { to } else { from });
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

/// The arguments of a call as printed: a whole argument that is a parenthesized integer conversion of a name or a
/// field path (`(i as usize)`) is printed without the parentheses (`xs.get(i as usize)`; rustc warns on them). This
/// runs on the finished argument text, after every borrow/value decision of the call site, so it never changes what
/// the argument is, only how it is spelled.
pub(crate) fn join_call_arguments(args: &[String]) -> String {
    args.iter().map(|a| bare_cast_argument(a)).collect::<Vec<_>>().join(", ")
}

fn bare_cast_argument(arg: &str) -> &str {
    let t = arg.trim();
    if !crate::ir::coercion::parens_wrap_whole(t) {
        return arg;
    }
    let inner = t[1..t.len() - 1].trim();
    let Some((value, ty)) = inner.rsplit_once(" as ") else { return arg };
    let place = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    if place && crate::type_classification::is_integer_type(ty) {
        inner
    } else {
        arg
    }
}

#[cfg(test)]
mod join_call_arguments_tests {
    use super::join_call_arguments;

    #[test]
    fn a_parenthesized_conversion_of_a_name_is_printed_bare() {
        let a = |v: &[&str]| join_call_arguments(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&["(i as usize)"]), "i as usize");
        assert_eq!(a(&["(self.n as u32)", "x"]), "self.n as u32, x");
        // kept: an operator expression, a borrow, a method call, a float cast, a call text the parens do not wrap
        assert_eq!(a(&["((i + 1) as usize)"]), "((i + 1) as usize)");
        assert_eq!(a(&["&(i as usize)"]), "&(i as usize)");
        assert_eq!(a(&["(v.len() as i64)"]), "(v.len() as i64)");
        assert_eq!(a(&["(x as f64)"]), "(x as f64)");
        assert_eq!(a(&["(a as usize) + (b as usize)"]), "(a as usize) + (b as usize)");
    }
}
