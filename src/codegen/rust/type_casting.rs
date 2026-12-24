// Auto-casting utilities for type conversions
// Extracted from generator.rs for better modularity

use crate::ir::safety_type::BaseType;
use crate::parser::ast::*;

/// True for an unsuffixed integer literal or arithmetic built only from such literals
/// (`7`, `1 + 7`, `-(2 * 3)`): an expression with no width of its own, which takes its typed peer's.
pub fn expression_is_literal_only_int(expr: &Expression) -> bool {
    use crate::parser::{BinaryOp, UnaryOp};
    match expr {
        Expression::Literal { value: Literal::Int(_), .. } => true,
        Expression::Unary { op: UnaryOp::Neg, operand, .. } => expression_is_literal_only_int(operand),
        Expression::Binary { left, op, right, .. } => {
            matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod)
                && expression_is_literal_only_int(left)
                && expression_is_literal_only_int(right)
        }
        _ => false,
    }
}

/// Untyped `let mut idx = 0` / `let mut colon_at = -1` — WJ `int`, never Rust `usize`.
pub fn expression_is_int_literal_init(expr: &Expression) -> bool {
    match expr {
        Expression::Literal {
            value: Literal::Int(_),
            ..
        } => true,
        Expression::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => matches!(
            *operand,
            Expression::Literal {
                value: Literal::Int(_),
                ..
            }
        ),
        _ => false,
    }
}

/// `let mut colon_at = -1` / `let mut i = -1` — signed sentinel, never Rust `usize`.
pub fn expression_is_negative_int_init(expr: &Expression) -> bool {
    match expr {
        Expression::Literal {
            value: Literal::Int(n),
            ..
        } => *n < 0,
        Expression::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => matches!(
            *operand,
            Expression::Literal {
                value: Literal::Int(n),
                ..
            } if *n >= 0
        ),
        _ => false,
    }
}

/// Generate a cast from usize to i64 if needed
pub fn maybe_cast_usize_to_int(expr_str: String, needs_cast: bool) -> String {
    if needs_cast {
        format!("({} as i64)", expr_str)
    } else {
        expr_str
    }
}

/// True when a WJ/parser type is the Rust `usize` capacity/index formal.
pub fn type_is_usize(ty: &Type) -> bool {
    matches!(ty, Type::Custom(n) if n == "usize")
}

/// WJ `int` / `i64` formals that may lower to runtime `usize` via fallback registry.
pub fn type_is_wj_int_formal(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Int32)
        || matches!(ty, Type::Custom(n) if n == "int" || n == "i64" || n == "i32")
}

/// True when a formal is Rust `i32` (e.g. `process::exit`, FFI status codes).
pub fn type_is_i32(ty: &Type) -> bool {
    matches!(ty, Type::Int32) || matches!(ty, Type::Custom(n) if n == "i32")
}

/// `i32` after peeling `&` / `&mut` — Copy autoderef (`*r` from `&i32`) is already
/// the formal width. Do not treat `Reference(Int32)` as a WJ `int` needing `as i32`.
pub fn type_is_i32_value(ty: &Type) -> bool {
    match ty {
        Type::Reference(inner) | Type::MutableReference(inner) => type_is_i32_value(inner),
        other => type_is_i32(other),
    }
}

/// Drive int literal suffixes while generating a call argument (P3.353 `set_if` coords).
pub fn assignment_int_peer_from_formal(formal: Option<&Type>) -> Option<Type> {
    if formal.is_some_and(type_is_i32) {
        return Some(Type::Int32);
    }
    if formal.is_some_and(type_is_wj_i64) {
        return Some(Type::Int);
    }
    if formal
        .is_some_and(|ty| matches!(ty, Type::Uint) || matches!(ty, Type::Custom(n) if n == "u32"))
    {
        return Some(Type::Uint);
    }
    // Signature width for `u64`/`usize`/narrow ints — `vec![10]` into `Vec<u64>`.
    if let Some(Type::Custom(n)) = formal {
        if matches!(
            n.as_str(),
            "u64" | "usize" | "isize" | "u8" | "i8" | "u16" | "i16"
        ) {
            return Some(Type::Custom(n.clone()));
        }
    }
    None
}

/// How an argument was printed and typed, read by the numeric formal coercions instead of its text (a text search
/// for `_i32` also matches a binding named `count_i32`). Built by `CodeGenerator::arg_facts`; each coercion that
/// re-prints the argument updates it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArgFacts {
    /// Width of the suffixed literal the printed text ends with (`7_i32`, `i + 1_usize`); `None` for anything else.
    pub trailing: Option<BaseType>,
    /// Some literal inside the argument was printed at `i64`.
    pub has_i64_literal: bool,
    /// The argument's type is text (`String::from(..)`, a `String`-returning call).
    pub is_text: bool,
}

impl ArgFacts {
    /// The argument text was re-printed as a cast (`(x as i32)`): it no longer ends with a literal.
    fn recast(&mut self) {
        self.trailing = None;
    }

    /// The argument (an integer literal) was re-printed with the suffix `width`.
    fn resuffixed(&mut self, width: &str) {
        self.trailing = crate::codegen::rust::solver_widths::printed_suffix_width(width);
        self.has_i64_literal = self.trailing == Some(BaseType::I64);
    }

    fn ends_with(&self, width: BaseType) -> bool {
        self.trailing == Some(width)
    }
}

/// When registry formals are missing, the integer value slot a std runtime type declares drives WJ `int` literal
/// suffixes (`std/sync/atomic.wj`: `AtomicI64::new(v: int)`, so `AtomicI64::new(0)`, `fetch_add(1, …)` in void
/// `@test` builders). A type the program declares itself is its own type, whatever its name.
pub fn assignment_int_peer_from_owner_type_name(
    type_name: &str,
    user_types: &std::collections::HashSet<String>,
) -> Option<Type> {
    let base = type_name.split('<').next().unwrap_or(type_name);
    let base = base.rsplit("::").next().unwrap_or(base);
    if user_types.contains(base) {
        return None;
    }
    crate::ir::stdlib_tables::std_value_slot(base)
        .filter(crate::codegen::rust::type_classification_utilities::is_integer_type)
}

// Coerce a WJ `int`/`i64` argument to an `i32` formal (`process::exit`).
///
/// Signature-driven: only when the resolved formal is `i32`. Literals already
/// suffixed `_i32` are left alone; identifiers/`i64` bindings get `as i32`.
/// Skip when the argument is already `i32` (including `&i32` / mixed-int I32
/// after IR Copy autoderef) — avoids `double((*r as i32))`.
pub fn coerce_arg_str_for_i32_formal(
    arg: &Expression,
    arg_str: &mut String,
    facts: &mut ArgFacts,
    formal: Option<&Type>,
    arg_type: Option<&Type>,
    mixed_int: Option<crate::type_inference::IntType>,
) {
    if !formal.is_some_and(type_is_i32) {
        return;
    }
    if (arg_type.is_some_and(type_is_i32_value)
        || mixed_int == Some(crate::type_inference::IntType::I32))
        && !facts.has_i64_literal
    {
        return;
    }
    if arg_str.contains(" as i32") || facts.ends_with(BaseType::I32) {
        return;
    }
    // Already a narrow int literal without suffix is fine for Rust inference,
    // but WJ defaults emit `_i64` — strip and re-suffix, or cast bindings.
    if let Expression::Literal {
        value: Literal::Int(val),
        ..
    } = arg
    {
        let i64_suf = format!("{val}_i64");
        if *arg_str == i64_suf || *arg_str == val.to_string() {
            *arg_str = format!("{val}_i32");
            facts.resuffixed("i32");
            return;
        }
    }
    append_int_cast(arg, arg_str, facts, "i32");
}

/// True when a formal is Rust `u32` / WJ `uint`.
pub fn type_is_u32(ty: &Type) -> bool {
    matches!(ty, Type::Uint) || matches!(ty, Type::Custom(n) if n == "u32")
}

/// WJ `int` / Rust `i64` formals (entity ids, etc.).
pub fn type_is_wj_i64(ty: &Type) -> bool {
    matches!(ty, Type::Int) || matches!(ty, Type::Custom(n) if n == "int" || n == "i64")
}

fn arg_str_emits_i32(arg_str: &str, facts: &ArgFacts) -> bool {
    facts.ends_with(BaseType::I32) || arg_str.contains(" as i32")
}

fn arg_str_emits_u32(arg_str: &str, facts: &ArgFacts) -> bool {
    facts.ends_with(BaseType::U32) || arg_str.contains(" as u32")
}

fn arg_str_emits_i64(arg_str: &str, facts: &ArgFacts) -> bool {
    facts.ends_with(BaseType::I64) || arg_str.contains(" as i64")
}

fn append_int_cast(arg: &Expression, arg_str: &mut String, facts: &mut ArgFacts, suffix: &str) {
    // An explicit literal suffix always wins: `0u32` is never re-cast to a formal's width. A formal
    // that disagrees is the callee lookup's mistake (or the user's, which rustc reports).
    if matches!(arg, Expression::Literal { value: Literal::IntSuffixed(..), .. }) {
        return;
    }
    if arg_str.contains(&format!(" as {suffix}")) {
        return;
    }
    // Integer/float casts yield Copy scalars. If auto-clone already appended `.clone()`
    // on a multi-use binding, drop it — never emit `(x as i32).clone()`.
    let without_clone = arg_str
        .strip_suffix(".clone()")
        .map(str::trim)
        .unwrap_or(arg_str);
    if without_clone != arg_str.as_str() && !without_clone.contains(" as ") {
        *arg_str = format!("({without_clone} as {suffix})");
        facts.recast();
        return;
    }
    if let Expression::Literal {
        value: Literal::Int(val),
        ..
    } = arg
    {
        if facts.ends_with(BaseType::I32) {
            *arg_str = format!("{val}_{suffix}");
            facts.resuffixed(suffix);
            return;
        }
        if suffix == "i64" && facts.ends_with(BaseType::I64) {
            return;
        }
        if suffix == "u32" && facts.ends_with(BaseType::U32) {
            return;
        }
    }
    // Always wrap the cast so a later `.clone()` cannot bind tighter than `as`
    // (`pz as i32.clone()` is invalid — must be `(pz as i32).clone()`, P3.372).
    // `as` also binds tighter than `*` (`(n * 48_i32 as u32)` is `n * (48 as u32)`).
    let core = arg_str
        .strip_suffix(".clone()")
        .map(str::trim)
        .unwrap_or(arg_str.as_str());
    let casted = crate::ir::target_encodings::rust_numeric_cast(core, suffix);
    *arg_str = if casted.starts_with('(') {
        casted
    } else {
        format!("({casted})")
    };
    facts.recast();
}

/// P3.368: i32-coord locals/literals into `i64` / WJ `int` formals (ECS entity ids).
pub fn coerce_arg_str_for_i64_formal(
    arg: &Expression,
    arg_str: &mut String,
    facts: &mut ArgFacts,
    formal: Option<&Type>,
    arg_type: Option<&Type>,
    mixed_int: Option<crate::type_inference::IntType>,
) {
    if !formal.is_some_and(type_is_wj_i64) {
        return;
    }
    if arg_type.is_some_and(type_is_wj_i64) || arg_str_emits_i64(arg_str, facts) {
        return;
    }
    if arg_type.is_some_and(type_is_i32)
        || arg_str_emits_i32(arg_str, facts)
        || mixed_int == Some(crate::type_inference::IntType::I32)
    {
        append_int_cast(arg, arg_str, facts, "i64");
    }
}

/// P3.368: i32-coord locals/literals into `u32` formals (GPU / texture FFI).
pub fn coerce_arg_str_for_u32_formal(
    arg: &Expression,
    arg_str: &mut String,
    facts: &mut ArgFacts,
    formal: Option<&Type>,
    arg_type: Option<&Type>,
    mixed_int: Option<crate::type_inference::IntType>,
) {
    if !formal.is_some_and(type_is_u32) {
        return;
    }
    if arg_type.is_some_and(type_is_u32) || arg_str_emits_u32(arg_str, facts) {
        return;
    }
    if arg_type.is_some_and(type_is_i32)
        || arg_str_emits_i32(arg_str, facts)
        || mixed_int == Some(crate::type_inference::IntType::I32)
    {
        append_int_cast(arg, arg_str, facts, "u32");
    }
}

/// All signature-driven numeric formal coercions (extern + IR terminal).
pub fn apply_numeric_formal_coercions(
    arg: &Expression,
    arg_str: &mut String,
    facts: &mut ArgFacts,
    formal: Option<&Type>,
    arg_type: Option<&Type>,
    mixed_int: Option<crate::type_inference::IntType>,
) {
    coerce_arg_str_for_usize_formal(None, arg, arg_str, facts, formal, false);
    coerce_arg_str_for_i32_formal(arg, arg_str, facts, formal, arg_type, mixed_int);
    coerce_arg_str_for_i64_formal(arg, arg_str, facts, formal, arg_type, mixed_int);
    coerce_arg_str_for_u32_formal(arg, arg_str, facts, formal, arg_type, mixed_int);
}

/// P3.368: struct literal field slot — i32 binding into u32/i64 field.
pub fn coerce_struct_field_numeric(
    arg: &Expression,
    expr_str: &mut String,
    facts: &mut ArgFacts,
    field_type: &Type,
    arg_type: Option<&Type>,
) {
    if type_is_u32(field_type) {
        coerce_arg_str_for_u32_formal(arg, expr_str, facts, Some(field_type), arg_type, None);
    } else if type_is_wj_i64(field_type) {
        coerce_arg_str_for_i64_formal(arg, expr_str, facts, Some(field_type), arg_type, None);
    }
}

/// Coerce a call argument to match a `usize` formal (Rust collection capacity/index).
///
/// Signature-driven: only runs when the resolved formal is `usize`. Skips when the
/// argument is already usize-typed or already lowered with `as usize` / `_usize`.
/// Undo a spurious `1_usize` / `n as usize` when the resolved formal is not `usize`
/// (e.g. numeric inference applied Vec::insert to a HashMap key before codegen).
fn expression_must_not_usize_coerce(
    gen: Option<&crate::codegen::rust::CodeGenerator<'_>>,
    arg: &Expression,
    arg_str: &str,
    facts: &ArgFacts,
) -> bool {
    if arg_str.contains(".to_string()") || facts.is_text || arg_str.contains("format!(") {
        return true;
    }
    if matches!(
        arg,
        Expression::Literal {
            value: Literal::String(_),
            ..
        } | Expression::StructLiteral { .. }
            | Expression::Tuple { .. }
    ) {
        return true;
    }
    let Some(gen) = gen else {
        return false;
    };
    if gen
        .infer_expression_type(arg)
        .is_some_and(|t| crate::codegen::rust::types::is_windjammer_text_type(&t))
    {
        return true;
    }
    if let Expression::Binary {
        op: crate::parser::BinaryOp::Add,
        left,
        right,
        ..
    } = arg
    {
        return [left, right].iter().any(|e| {
            gen.infer_expression_type(e)
                .is_some_and(|t| crate::codegen::rust::types::is_windjammer_text_type(&t))
        });
    }
    false
}

pub fn strip_erroneous_usize_suffix_for_non_usize_formal(
    gen: Option<&crate::codegen::rust::CodeGenerator<'_>>,
    arg: &Expression,
    arg_str: &mut String,
    facts: &ArgFacts,
    formal: Option<&Type>,
) {
    if formal.is_some_and(type_is_usize) {
        return;
    }
    // `x as usize` written in the source is the program, not a stale suffix (`chars().nth(r as usize)`).
    if matches!(arg, Expression::Cast { type_, .. } if type_is_usize(type_)) {
        return;
    }
    if expression_must_not_usize_coerce(gen, arg, arg_str, facts) {
        if let Some(base) = arg_str.strip_suffix(" as usize") {
            *arg_str = base.to_string();
        } else if let Some(base) = arg_str
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(" as usize)"))
        {
            *arg_str = base.to_string();
        }
        return;
    }
    match arg {
        Expression::Literal {
            value: Literal::Int(val),
            ..
        } => {
            let expected = format!("{val}_usize");
            if *arg_str == expected {
                *arg_str = val.to_string();
            }
        }
        Expression::Identifier { .. } => {
            if let Some(base) = arg_str.strip_suffix(" as usize") {
                *arg_str = base.to_string();
            }
        }
        _ => {
            if let Some(base) = arg_str
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix(" as usize)"))
            {
                *arg_str = base.to_string();
            } else if let Some(base) = arg_str.strip_suffix(" as usize") {
                *arg_str = base.to_string();
            }
        }
    }
}

pub fn coerce_arg_str_for_usize_formal(
    gen: Option<&crate::codegen::rust::CodeGenerator<'_>>,
    arg: &Expression,
    arg_str: &mut String,
    facts: &mut ArgFacts,
    formal: Option<&Type>,
    arg_already_usize: bool,
) {
    if !formal.is_some_and(type_is_usize) {
        return;
    }
    // stale `&idx as usize` (borrow prefixed without parens onto a cast) — peel
    // so Owned usize formals receive `idx as usize`.
    if let Some(rest) = arg_str.strip_prefix('&') {
        if !rest.starts_with("mut ") && rest.contains(" as usize") && !rest.starts_with('(') {
            *arg_str = rest.to_string();
        }
    }
    if expression_must_not_usize_coerce(gen, arg, arg_str, facts) {
        return;
    }
    // Whole-expression casts are done. Do **not** treat `i + j + 1_usize` as already
    // usize — that mixes i64 counters with a usize literal suffix (haystack / a downstream application).
    // Must run *before* `arg_already_usize`: loop-vs-`.len()` inference can mark the
    // Binary usize while identifiers still emit i64.
    // Only rewrite when `strip_embedded_usize_literal_suffixes` actually removes a
    // numeric `N_usize` suffix. Bare locals whose *names* end in `_usize`
    // (`sparse_idx_usize`) must fall through — they are not literal suffixes.
    if !arg_str.contains(" as usize") && facts.ends_with(BaseType::Usize)
        && !matches!(
            arg,
            Expression::Literal {
                value: Literal::Int(_),
                ..
            }
        ) {
            let cleaned = strip_embedded_usize_literal_suffixes(arg_str);
            if cleaned != *arg_str {
                *arg_str = format!("({cleaned}) as usize");
                facts.recast();
                return;
            }
        }
    if arg_already_usize {
        return;
    }
    if arg_str.contains(" as usize") || arg_str.contains("wj_as::<usize") || arg_str.ends_with("usize::MAX)") {
        return;
    }
    // Never usize-cast text / constructed values. A wrong suffix signature
    // (Vec::insert vs HashMap::insert) must not turn `"key".to_string()` into usize.
    // Struct / tuple literals into owned Custom formals must never become `as usize`
    // (`drain(DenseCsr { n: 3 })`).
    if matches!(
        arg,
        Expression::Literal {
            value: Literal::String(_),
            ..
        } | Expression::StructLiteral { .. }
            | Expression::Tuple { .. }
    ) || arg_str.contains(".to_string()")
        || facts.is_text
        || arg_str.contains("format!(")
    {
        return;
    }
    // Strip a stale signed cast from IR when WJ used to declare int capacity
    // (`n as i64` → `n as usize` for Rust HashMap::with_capacity).
    if let Some(base) = arg_str.strip_suffix(" as i64") {
        *arg_str = format!("{base} as usize");
        facts.recast();
        return;
    }
    if let Some(base) = arg_str
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(" as i64)"))
    {
        *arg_str = format!("({base}) as usize");
        facts.recast();
        return;
    }
    match arg {
        Expression::Literal {
            value: Literal::Int(val),
            ..
        } => {
            *arg_str = format!("{val}_usize");
            facts.resuffixed("usize");
            return;
        }
        Expression::Identifier { name, .. } => {
            // Owned `usize` formals take by value — peel stale `&` / `&mut` from
            // reuse / mut-local tracking (`&mut i as usize` is E0606).
            let base = arg_str
                .strip_prefix("&mut ")
                .or_else(|| arg_str.strip_prefix('&'))
                .unwrap_or(arg_str);
            // True ref locals (`let ri = &i`) need `*ri as usize` — Rust does not
            // auto-copy `&T` into owned usize. Only when emit-truth says shared ref
            // (`identifier_already_ref`); for-loop Copy values stay bare.
            let needs_deref =
                gen.is_some_and(|g| g.identifier_already_ref(name)) && !base.starts_with('*');
            // Auto-clone may already be present (`n.clone()`); cast yields Copy usize —
            // drop the clone. Never `n as usize.clone()`.
            if let Some(inner) = base.strip_suffix(".clone()") {
                let core = if needs_deref && !inner.starts_with('*') {
                    format!("*{inner}")
                } else {
                    inner.to_string()
                };
                *arg_str = format!("({core} as usize)");
            } else if needs_deref {
                *arg_str = format!("*{base} as usize");
            } else {
                *arg_str = format!("{base} as usize");
            }
        }
        _ => {
            *arg_str = format!("({arg_str}) as usize");
        }
    }
    facts.recast();
}

/// Peel `N_usize` → `N` inside compound expressions so the outer `(…) as usize` is valid: a numeric literal token
/// (a digit run not glued to an identifier) whose suffix names `usize`.
fn strip_embedded_usize_literal_suffixes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            out.push_str(&s[start..i]);
            // Only a bare literal, not `x1_usize`.
            let prev_ok = start == 0 || matches!(bytes[start - 1], b'(' | b'[' | b' ' | b'+' | b'-' | b'*' | b'/' | b'%' | b',' | b'=');
            if prev_ok && bytes.get(i) == Some(&b'_') {
                let suffix_end = (i + 1..bytes.len()).find(|&k| !(bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_')).unwrap_or(bytes.len());
                if crate::codegen::rust::solver_widths::printed_suffix_width(&s[i + 1..suffix_end]) == Some(BaseType::Usize) {
                    i = suffix_end;
                }
            }
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Generate a cast for usize in binary operations
pub fn cast_for_usize_binary_op(
    left_str: &str,
    right_str: &str,
    left_is_usize: bool,
    right_is_usize: bool,
) -> (String, String) {
    match (left_is_usize, right_is_usize) {
        (true, false) => {
            // Cast left (usize) to match right (int)
            (format!("({} as i64)", left_str), right_str.to_string())
        }
        (false, true) => {
            // Cast right (usize) to match left (int)
            (left_str.to_string(), format!("({} as i64)", right_str))
        }
        _ => {
            // No casting needed
            (left_str.to_string(), right_str.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cast the user wrote (`nth(r as usize)`) is the program, not a stale suffix: never stripped.
    #[test]
    fn explicit_usize_cast_is_never_stripped() {
        let r = Expression::Identifier {
            name: "r".into(),
            location: Default::default(),
        };
        let cast = Expression::Cast {
            expr: Box::leak(Box::new(r)),
            type_: Type::Custom("usize".into()),
            wrapping: false,
            location: Default::default(),
        };
        let mut s = "r as usize".to_string();
        strip_erroneous_usize_suffix_for_non_usize_formal(None, &cast, &mut s, &ArgFacts::default(), None);
        assert_eq!(s, "r as usize");
    }

    #[test]
    fn int_literal_init_includes_zero_and_negative() {
        let zero = Expression::Literal {
            value: Literal::Int(0),
            location: Default::default(),
        };
        assert!(expression_is_int_literal_init(&zero));
        assert!(!expression_is_negative_int_init(&zero));
        let neg = Expression::Literal {
            value: Literal::Int(-1),
            location: Default::default(),
        };
        assert!(expression_is_int_literal_init(&neg));
        assert!(expression_is_negative_int_init(&neg));
    }

    #[test]
    fn test_maybe_cast_usize_to_int() {
        assert_eq!(
            maybe_cast_usize_to_int("vec.len()".to_string(), true),
            "(vec.len() as i64)"
        );
        assert_eq!(maybe_cast_usize_to_int("42".to_string(), false), "42");
    }

    #[test]
    fn test_cast_for_usize_binary_op() {
        let (left, right) = cast_for_usize_binary_op("vec.len()", "10", true, false);
        assert_eq!(left, "(vec.len() as i64)");
        assert_eq!(right, "10");

        let (left, right) = cast_for_usize_binary_op("10", "vec.len()", false, true);
        assert_eq!(left, "10");
        assert_eq!(right, "(vec.len() as i64)");

        let (left, right) = cast_for_usize_binary_op("x", "y", false, false);
        assert_eq!(left, "x");
        assert_eq!(right, "y");
    }

    #[test]
    fn coerce_usize_formal_wraps_mixed_even_when_already_usize() {
        let arg = Expression::Identifier {
            name: "i".into(),
            location: Default::default(),
        };
        let mut s = "i + j + 1_usize".to_string();
        coerce_arg_str_for_usize_formal(
            None,
            &arg,
            &mut s,
            &mut ArgFacts { trailing: Some(BaseType::Usize), ..Default::default() },
            Some(&Type::Custom("usize".into())),
            true,
        );
        assert_eq!(s, "(i + j + 1) as usize");
    }

    #[test]
    fn coerce_usize_formal_keeps_bare_usize_local_named_with_usize_suffix() {
        // Variable name ends in `_usize` but is already typed usize — must not become
        // `(sparse_idx_usize) as usize` (Vec::remove / ownership_field_test).
        let arg = Expression::Identifier {
            name: "sparse_idx_usize".into(),
            location: Default::default(),
        };
        let mut s = "sparse_idx_usize".to_string();
        coerce_arg_str_for_usize_formal(
            None,
            &arg,
            &mut s,
            &mut ArgFacts::default(),
            Some(&Type::Custom("usize".into())),
            true,
        );
        assert_eq!(s, "sparse_idx_usize");
    }

    #[test]
    fn coerce_usize_formal_wraps_mixed_i64_plus_usize_literal() {
        use crate::parser::{Expression, Literal, Type};
        // Approximate Binary `i + j + 1` lowered as `i + j + 1_usize`.
        let _arg = Expression::Literal {
            value: Literal::Int(1),
            location: Default::default(),
        };
        // Use a non-literal expr shape via Identifier so we hit the binary path —
        // the AST kind gates the early-return; the string is what we normalize.
        let arg = Expression::Identifier {
            name: "i".into(),
            location: Default::default(),
        };
        let mut s = "i + j + 1_usize".to_string();
        coerce_arg_str_for_usize_formal(
            None,
            &arg,
            &mut s,
            &mut ArgFacts { trailing: Some(BaseType::Usize), ..Default::default() },
            Some(&Type::Custom("usize".into())),
            false,
        );
        assert_eq!(s, "(i + j + 1) as usize");
        let _ = Literal::Int(0);
    }

    #[test]
    fn coerce_i32_formal_skips_copy_ref_autoderef() {
        let arg = Expression::Identifier {
            name: "r".into(),
            location: Default::default(),
        };
        let mut s = "*r".to_string();
        coerce_arg_str_for_i32_formal(
            &arg,
            &mut s,
            &mut ArgFacts::default(),
            Some(&Type::Int32),
            Some(&Type::Reference(Box::new(Type::Int32))),
            None,
        );
        assert_eq!(s, "*r", "IR autoderef of &i32 must not become (*r as i32)");

        let mut s = "*r".to_string();
        coerce_arg_str_for_i32_formal(
            &arg,
            &mut s,
            &mut ArgFacts::default(),
            Some(&Type::Int32),
            None,
            Some(crate::type_inference::IntType::I32),
        );
        assert_eq!(
            s, "*r",
            "mixed-int I32 pointee must not cast after autoderef"
        );
    }
}
