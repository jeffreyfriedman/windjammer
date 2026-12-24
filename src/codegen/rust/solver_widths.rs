//! Integer widths the numeric solver fixed (ADR-0028), read by the Rust backend.
//!
//! The solver publishes per-function facts on `IrFunction` (`literal_widths`,
//! `solver_local_widths`, `index_source_widths`, keyed by source position or local name). This
//! module is the backend's only reader: it answers "which width did the solver give this
//! operand", and the legacy width deciders run only where it answers `None`.

use crate::codegen::rust::CodeGenerator;
use crate::ir::safety_type::BaseType;
use crate::parser::{Expression, Literal, Type, UnaryOp};

/// The type the whole of a printed expression is cast to: `i32` for `((xs.len() as i32))`, none for `f(n as i32)`.
fn outer_cast(printed: &str) -> Option<&str> {
    let mut text = printed.trim();
    while let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        let mut depth = 0i32;
        if inner.chars().any(|c| { depth += i32::from(c == '(') - i32::from(c == ')'); depth < 0 }) {
            break;
        }
        text = inner.trim();
    }
    text.rsplit_once(" as ").map(|(_, name)| name).filter(|name| name.chars().all(char::is_alphanumeric))
}

/// A number whose type no declaration and no use settles, where the build would have had to cut a value to a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnsettledNumber {
    line: usize,
    column: usize,
    /// The local that needs a written type, where there is one.
    name: Option<String>,
}

impl UnsettledNumber {
    fn message(&self) -> String {
        let what = self.name.as_ref().map_or_else(|| "this number".to_string(), |name| format!("`{name}`"));
        format!("the type of {what} is not known here, and a guess could cut a larger number")
    }
}

/// Width each numeric literal was last printed at, keyed by AST node address: the literal printer's own decision,
/// read back by the cast deciders instead of the generated text (`printed_*` below). `None`: printed bare.
pub(crate) type PrintedWidths = std::cell::RefCell<std::collections::HashMap<usize, Option<BaseType>>>;

/// Rust spelling of an integer `BaseType` (`None` for non-integers).
pub(crate) fn rust_int_name(base: &BaseType) -> Option<&'static str> {
    Some(match base {
        BaseType::I8 => "i8",
        BaseType::I16 => "i16",
        BaseType::I32 => "i32",
        BaseType::I64 => "i64",
        BaseType::I128 => "i128",
        BaseType::Isize => "isize",
        BaseType::U8 => "u8",
        BaseType::U16 => "u16",
        BaseType::U32 => "u32",
        BaseType::U64 => "u64",
        BaseType::U128 => "u128",
        BaseType::Usize => "usize",
        _ => return None,
    })
}

/// The parser type the legacy codegen state uses for an integer width (`int` for i64).
pub(crate) fn int_width_as_type(base: &BaseType) -> Option<Type> {
    Some(match base {
        BaseType::I64 => Type::Int,
        BaseType::I32 => Type::Int32,
        other => Type::Custom(rust_int_name(other)?.to_string()),
    })
}

/// An index the solver converted (`(k as usize)`, NUM-USIZE-TO-INT at the index) is printed without the parentheses
/// (the brackets delimit it: `v[k as usize]`), and a conversion the program wrote to another integer type is
/// retargeted rather than stacked (`clamped as i64` indexes as `clamped as usize`).
pub(crate) fn bare_index_conversion(idx: String) -> String {
    let Some(inner) = idx.strip_prefix('(').and_then(|s| s.strip_suffix(" as usize)")) else { return idx };
    // The outer parentheses must enclose the whole conversion: `(a) + (b as usize)` is not one.
    let mut depth = 0i32;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return idx;
        }
    }
    let mut core = inner;
    for mid in [" as i64", " as i32", " as int"] {
        if let Some(base) = core.strip_suffix(mid) {
            core = base;
        }
    }
    format!("{core} as usize")
}

impl<'ast> CodeGenerator<'ast> {
    /// NUM-USIZE-TO-INT: print the conversions the solver placed on this expression — an index source
    /// of another width (`(v.len() as i64)`) or a `usize` value stored into a wider slot.
    pub(in crate::codegen::rust) fn apply_solver_conversion(&self, expr: &Expression<'ast>, emitted: String) -> String {
        let Some(f) = self.current_ir_function.as_ref() else { return emitted };
        let target = match expr {
            Expression::MethodCall { arguments, .. } if arguments.is_empty() => crate::ir::numeric_defaults::literal_key(expr)
                .and_then(|k| f.index_source_widths.get(&k))
                .filter(|w| **w != BaseType::Usize),
            _ => None,
        }
        .or_else(|| crate::ir::numeric_facts::conversion_key(expr).and_then(|k| f.usize_conversions.get(&k)));
        match target.and_then(rust_int_name) {
            Some(t) if !emitted.ends_with(&format!(" as {t})")) => {
                // `as` binds tighter than any binary operator: `(i + 1) as i64`, not `i + 1 as i64`.
                if matches!(expr, Expression::Binary { .. } | Expression::Unary { .. }) {
                    format!("(({emitted}) as {t})")
                } else if self.is_borrowed_copy_value(expr) && !emitted.starts_with('*') {
                    // `as` does not see through a reference: a borrowed loop element `a: &i64`
                    // converts as `*a as usize`, never `a as usize`.
                    format!("(*{emitted} as {t})")
                } else {
                    format!("({emitted} as {t})")
                }
            }
            _ => emitted,
        }
    }

    /// The expression's declared or inferred type is a reference to a `Copy` value (`&i64`).
    fn is_borrowed_copy_value(&self, expr: &Expression<'ast>) -> bool {
        matches!(expr, Expression::Identifier { .. })
            && matches!(
                self.infer_expression_type(expr),
                Some(Type::Reference(inner) | Type::MutableReference(inner)) if self.is_type_copy(&inner)
            )
    }

    /// Integer width of a block tail: a tail is unified with its block's (or the function's) value, so
    /// when the solver fixed its width there is nothing to cast; otherwise the legacy W5 casts to the
    /// function's `int`/`i32` return width apply.
    pub(in crate::codegen::rust) fn cast_tail_to_return_int_width(&self, expr_str: &mut String, expr: &Expression<'ast>) {
        // A branch of `let b = if .. { .. } else { .. }` is the binding's value, not the function's result.
        if self.idiom.binding_value_depth > 0 || self.solver_operand_width(expr).is_some() {
            return;
        }
        let target = match &self.current_function_return_type {
            Some(Type::Int) => Some("int"),
            Some(Type::Custom(name)) if name == "i64" || name == "int" => Some("int"),
            Some(Type::Int32) => Some("i32"),
            Some(Type::Custom(name)) if name == "i32" => Some("i32"),
            _ => None,
        };
        self.maybe_cast_usize_to_int_target(expr_str, expr, target);
        if let Some(ret) = self.current_function_return_type.as_ref().filter(|t| matches!(t, Type::Option(_))) {
            self.convert_usize_into_declared_int(expr_str, expr, ret);
        }
        self.maybe_cast_to_function_return_int_width(expr_str, expr);
        crate::codegen::rust::type_classification_utilities::strip_redundant_same_width_int_cast(expr_str);
    }

    /// Width the solver fixed for an integer literal (NUM-LITERAL-WIDTH, any width).
    pub(in crate::codegen::rust) fn solver_literal_width(&self, lit: &Expression<'ast>) -> Option<&BaseType> {
        let f = self.current_ir_function.as_ref()?;
        f.literal_widths.get(&crate::ir::numeric_defaults::literal_key(lit)?)
    }

    /// A float literal printed at the width the solver fixed from its uses (the float class), if any, with that width.
    pub(in crate::codegen::rust) fn solver_float_literal(&self, lit: &Expression<'ast>, value: f64) -> Option<(String, &'static str)> {
        let suffix = match self.solver_literal_width(lit)? {
            BaseType::F32 => "f32",
            BaseType::F64 => "f64",
            _ => return None,
        };
        let s = value.to_string();
        // a whole finite value prints without a fraction (`2`); infinities and NaN print as words and stay as they are
        let s = if !value.is_finite() || s.contains(['.', 'e', 'E']) { s } else { format!("{s}.0") };
        Some((format!("{s}_{suffix}"), suffix))
    }

    /// Width the solver fixed for this read of a local (NUM-USE-WIDTH: the binding the read names, by position).
    pub(in crate::codegen::rust) fn solver_use_width(&self, ident: &Expression<'ast>) -> Option<BaseType> {
        let f = self.current_ir_function.as_ref()?;
        f.use_widths.get(&crate::ir::numeric_defaults::literal_key(ident)?).cloned()
    }

    /// Width of a `let` binding: the name's NUM-LOCAL-WIDTH, else the initializer's own fact (NUM-USE-WIDTH: a name
    /// bound again with another width has no name fact, so `let mut i = 0` is `0_usize` here and `0_u32` later).
    pub(in crate::codegen::rust) fn solver_binding_width(&self, name: Option<&str>, init: &Expression<'ast>) -> Option<BaseType> {
        name.and_then(|n| self.solver_local_width(n).cloned()).or_else(|| self.solver_operand_width(init))
    }

    /// Width the solver fixed for a singly bound local (NUM-LOCAL-WIDTH).
    pub(in crate::codegen::rust) fn solver_local_width(&self, name: &str) -> Option<&BaseType> {
        self.current_ir_function.as_ref()?.solver_local_widths.get(name)
    }

    /// ADR-0028: both operands of a binary operator have one solver width, so there is nothing to
    /// decide and no cast to place (the W3 peer/promotion deciders are skipped).
    pub(in crate::codegen::rust) fn solver_agrees(&self, left: &Expression<'ast>, right: &Expression<'ast>) -> bool {
        self.solver_operand_width(left).is_some_and(|l| self.solver_operand_width(right) == Some(l))
    }

    /// NUM-STD-SIG: a numeric method whose receiver and argument widths the solver fixed (`u.rotate_left(3)` takes a
    /// `u32`, `ten.min(three)` is one class) needs no formal-driven cast at the argument.
    pub(in crate::codegen::rust) fn solver_typed_numeric_call(&self, receiver: Option<&Expression<'ast>>, arg: &Expression<'ast>) -> bool {
        receiver.is_some_and(|r| self.solver_operand_width(r).is_some()) && self.solver_operand_width(arg).is_some()
    }

    /// Width of an integer operand as the solver fixed it, when every part of it has a fact:
    /// literals, published locals, `len()`-like index sources that stay `usize`, casts, and
    /// arithmetic over operands of one width. `None` hands the decision to the legacy path.
    pub(in crate::codegen::rust) fn solver_operand_width(&self, expr: &Expression<'ast>) -> Option<BaseType> {
        match expr {
            Expression::Literal { value: Literal::Int(_), .. } => self.solver_literal_width(expr).cloned(),
            Expression::Identifier { name, .. } => self
                .solver_use_width(expr)
                .or_else(|| self.solver_local_width(name).cloned())
                .or_else(|| self.solver_value_width(expr)),
            Expression::MethodCall { .. } => {
                let f = self.current_ir_function.as_ref()?;
                f.index_source_widths.get(&crate::ir::numeric_defaults::literal_key(expr)?).cloned().or_else(|| self.solver_value_width(expr))
            }
            Expression::Unary { op: UnaryOp::Neg, operand, .. } => self.solver_operand_width(operand),
            Expression::Binary { left, op, right, .. } => {
                use crate::parser::BinaryOp::*;
                // a shift has the width of the shifted operand; the shift amount is its own class
                if matches!(op, Shl | Shr) {
                    return self.solver_operand_width(left);
                }
                if !matches!(op, Add | Sub | Mul | Div | Mod | BitAnd | BitOr | BitXor) {
                    return None;
                }
                let l = self.solver_operand_width(left)?;
                (self.solver_operand_width(right)? == l).then_some(l)
            }
            Expression::FieldAccess { .. } | Expression::Index { .. } | Expression::Call { .. } => self.solver_value_width(expr),
            _ => None,
        }
    }

    /// `an_int + an_i32` (NUM-MIXED-WIDTH): the narrower operand is widened to the other's declared width, so no value is
    /// cut to fit. Returns whether it was: `false` where the widths are not both declared, or neither holds the other.
    pub(in crate::codegen::rust) fn widen_mixed_operands(&self, left: (&Expression<'ast>, &mut String), right: (&Expression<'ast>, &mut String)) -> bool {
        use crate::type_inference::int_conversion_table::{is_lossless, IntWidth};
        let width = |e: &Expression<'ast>| {
            let key = crate::ir::numeric_facts::conversion_key(e)?;
            IntWidth::from_name(rust_int_name(self.current_ir_function.as_ref()?.mixed_widths.get(&key)?)?)
        };
        let (Some(l), Some(r)) = (width(left.0), width(right.0)) else { return false };
        let (narrow, printed, wide) = match (is_lossless(l, r), is_lossless(r, l)) {
            (true, false) => (left.0, left.1, r),
            (false, true) => (right.0, right.1, l),
            _ => return false,
        };
        let deref = if self.is_borrowed_copy_value(narrow) && !printed.starts_with('*') { "*" } else { "" };
        *printed = format!("({deref}{printed} as {})", wide.rust_name());
        true
    }

    /// `len() < n`: the length side takes the declared width of the side it is compared with, an unsigned counter goes to
    /// `usize`. Returns whether a cast was printed.
    pub(in crate::codegen::rust) fn cast_len_to_compared_width(
        &self,
        (left, left_str, left_is_usize): (&Expression<'ast>, &mut String, bool),
        (right, right_str, right_is_usize): (&Expression<'ast>, &mut String, bool),
    ) -> bool {
        let narrow_unsigned = |expr: &Expression<'ast>| {
            self.infer_expression_type(expr)
                .is_some_and(|t| matches!(t, Type::Uint) || matches!(t, Type::Custom(n) if n == "u32" || n == "u64"))
        };
        let width = |e: &Expression<'ast>| self.expression_narrow_signed_width_for_len_compare(e).or_else(|| self.expression_unsigned_width_for_len_cast(e));
        if narrow_unsigned(left) && right_is_usize {
            *left_str = format!("{left_str} as usize");
        } else if narrow_unsigned(right) && left_is_usize {
            *right_str = format!("{right_str} as usize");
        } else if right_is_usize && !left_is_usize {
            let Some(width) = width(left) else { return false };
            *right_str = format!("({right_str} as {width})");
        } else if left_is_usize && !right_is_usize {
            let Some(width) = width(right) else { return false };
            *left_str = format!("({left_str} as {width})");
        } else {
            return false;
        }
        true
    }

    /// Whether neither a declaration nor a use settled this value's width (NUM-UNSETTLED).
    pub(in crate::codegen::rust) fn is_unsettled(&self, expr: &Expression<'ast>) -> bool {
        let known = |f: &crate::ir::IrFunction| crate::ir::numeric_facts::conversion_key(expr).is_some_and(|key| f.unsettled.contains(&key));
        self.current_ir_function.as_ref().is_some_and(known)
    }

    /// The printed text of an operand whose own code can end in a cast (`n as i32`, `a + (b as i32)`), which is not one the
    /// generator adds to fit the other operand; nothing for any other operand.
    pub(in crate::codegen::rust) fn written_cast(expr: &Expression<'ast>, printed: &str) -> String {
        match expr {
            Expression::Cast { .. } | Expression::Binary { .. } | Expression::Unary { .. } | Expression::Block { .. } => printed.to_string(),
            _ => String::new(),
        }
    }

    /// `total += chunk.len()` printed as `total += chunk.len() as i32`, where only a guess says that `total` is an `i32`:
    /// the build is refused, because the cast would cut a large number and nothing in the program asked for it.
    pub(in crate::codegen::rust) fn refuse_cut_to_a_guess(&self, (value, before, after): (&Expression<'ast>, &str, &str), other: &Expression<'ast>) {
        use crate::type_inference::int_conversion_table::IntWidth;
        if before == after || !(self.is_unsettled(value) || self.is_unsettled(other)) || matches!(value, Expression::Literal { .. }) {
            return;
        }
        let Some(to) = outer_cast(after).and_then(IntWidth::from_name) else { return };
        let from = self.infer_expression_type(value).as_ref().and_then(Self::int_rust_type_name).and_then(IntWidth::from_name);
        if to.bits() >= from.map_or(64, IntWidth::bits) {
            return;
        }
        let (line, column) = value.location().as_ref().map_or((0, 0), |l| (l.line, l.column));
        let name = [other, value].into_iter().find_map(|e| match e {
            Expression::Identifier { name, .. } if self.is_unsettled(e) => Some(name.clone()),
            _ => None,
        });
        let number = UnsettledNumber { line, column, name };
        let mut numbers = self.unsettled_numbers.borrow_mut();
        if !numbers.contains(&number) {
            // Generated text used without `refuse_unsettled_numbers` does not compile either.
            self.boundary_signature_errors.borrow_mut().push(format!("line {line}: {}", number.message()));
            numbers.push(number);
        }
    }

    /// The value of a compound assignment, printed at the width `cast` of the counter it is added to.
    pub(in crate::codegen::rust) fn cast_to_counter(&self, value: &Expression<'ast>, printed: &str, cast: &str, counter: &Expression<'ast>) -> String {
        let cast_value = match value {
            Expression::Binary { .. } | Expression::Call { .. } => format!("({printed}) as {cast}"),
            _ => format!("{printed} as {cast}"),
        };
        self.refuse_cut_to_a_guess((value, "", &cast_value), counter);
        cast_value
    }

    /// The build error for the numbers `refuse_cut_to_a_guess` found in this file.
    pub(crate) fn refuse_unsettled_numbers(&self, file: &std::path::Path) -> anyhow::Result<()> {
        let numbers = self.unsettled_numbers.borrow();
        if numbers.is_empty() {
            return Ok(());
        }
        let shown = |n: &UnsettledNumber| {
            let name = n.name.as_deref().unwrap_or("n");
            format!("{}\n  --> {}:{}:{}\n  = help: write its type, for example `let {name}: int = ..`", n.message(), file.display(), n.line, n.column)
        };
        anyhow::bail!("{}", numbers.iter().map(shown).collect::<Vec<_>>().join("\n\n"))
    }

    /// Width the solver fixed for a value that is no local (NUM-OPERAND-WIDTH).
    fn solver_value_width(&self, expr: &Expression<'ast>) -> Option<BaseType> {
        let key = crate::ir::numeric_facts::conversion_key(expr)?;
        self.current_ir_function.as_ref()?.operand_widths.get(&key).cloned()
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The operand is an integer by a fact, not a guess: a cast to a declared integer type, or a value the solver gave an
    /// integer width. Legacy float classes never apply to it (`whole * 10 + (b - 48) as i32` printed
    /// `(whole * 10) as f32 + ..`).
    pub(in crate::codegen::rust) fn is_declared_integer_operand(&self, expr: &Expression<'ast>) -> bool {
        if let Expression::Cast { type_, .. } = expr {
            return crate::ir::solver::is_integer_type(&crate::ir::node::parser_type_to_base_type(type_));
        }
        self.solver_operand_width(expr).is_some_and(|b| crate::ir::solver::is_integer_type(&b))
    }
}

/// Width a printed literal suffix names (`i32`, `f64`): a Rust numeric type name, read as a declared type.
pub(crate) fn printed_suffix_width(suffix: &str) -> Option<BaseType> {
    let base = crate::ir::node::parser_type_to_base_type(&Type::Custom(suffix.to_string()));
    (crate::ir::solver::is_integer_type(&base) || matches!(base, BaseType::F32 | BaseType::F64)).then_some(base)
}

/// Printed-literal facts: the width the literal printer chose for each numeric literal it emitted. The cast deciders
/// ask these instead of searching the generated text for a suffix (a text search also matches a binding named
/// `count_i32` or `best_idx_usize`).
impl<'ast> CodeGenerator<'ast> {
    fn node_key(expr: &Expression<'ast>) -> usize {
        expr as *const Expression<'ast> as usize
    }

    /// Record the width a numeric literal (or a folded constant standing for `expr`) was printed at.
    pub(in crate::codegen::rust) fn note_printed_literal(&self, expr: &Expression<'ast>, suffix: Option<&str>) {
        let width = suffix.and_then(printed_suffix_width);
        self.printed_literal_widths.borrow_mut().insert(Self::node_key(expr), width);
    }

    /// Copy the printed-width fact of `from` (a folded node) onto `to` (the source expression it stands for).
    pub(in crate::codegen::rust) fn note_printed_as(&self, to: &Expression<'ast>, from: &Expression<'ast>) {
        let fact = self.printed_literal_widths.borrow().get(&Self::node_key(from)).cloned();
        if let Some(fact) = fact {
            self.printed_literal_widths.borrow_mut().insert(Self::node_key(to), fact);
        }
    }

    /// The node itself was printed as a numeric literal: `Some(width)` (`None` inside: printed bare).
    fn printed_fact(&self, expr: &Expression<'ast>) -> Option<Option<BaseType>> {
        self.printed_literal_widths.borrow().get(&Self::node_key(expr)).cloned()
    }

    /// Width of the suffixed numeric literal the expression's printed text ends with: a literal, a negated literal, or
    /// the right operand of a binary expression (`i + 1_i32`). `None` when the text ends with anything else.
    pub(in crate::codegen::rust) fn trailing_printed_width(&self, expr: &Expression<'ast>) -> Option<BaseType> {
        if let Some(fact) = self.printed_fact(expr) {
            return fact;
        }
        match expr {
            Expression::Unary { op: UnaryOp::Neg, operand, .. } => self.trailing_printed_width(operand),
            Expression::Binary { right, .. } => self.trailing_printed_width(right),
            _ => None,
        }
    }

    /// The expression's printed text ends with a literal suffixed at `width`.
    pub(in crate::codegen::rust) fn ends_with_printed(&self, expr: &Expression<'ast>, width: BaseType) -> bool {
        self.trailing_printed_width(expr) == Some(width)
    }

    /// The printed text ends with a literal suffixed at the integer width `int` (`false` for `Unknown`).
    pub(in crate::codegen::rust) fn ends_with_printed_int(&self, expr: &Expression<'ast>, int: crate::type_inference::IntType) -> bool {
        int != crate::type_inference::IntType::Unknown
            && self.trailing_printed_width(expr).is_some_and(|w| Some(w) == printed_suffix_width(int.rust_suffix()))
    }

    /// Like [`Self::contains_printed`], but not looking inside index brackets (`v[i as usize]` loads an element).
    pub(in crate::codegen::rust) fn contains_printed_outside_index(&self, expr: &Expression<'ast>, width: BaseType) -> bool {
        if let Some(fact) = self.printed_fact(expr) {
            return fact == Some(width);
        }
        if let Expression::Index { object, .. } = expr {
            return self.contains_printed_outside_index(object, width);
        }
        let mut found = false;
        for_each_operand(expr, &mut |e| found = found || self.contains_printed_outside_index(e, width.clone()));
        found
    }

    /// An integer literal printed at a width that `promoted` widens or re-signs (`1_i64` under an `i32` promotion,
    /// `1_i32` under `i64`/`u32`, `1_u64` under `u32`) is re-printed at `promoted`. `false` when it is no such literal.
    pub(in crate::codegen::rust) fn resuffix_int_literal_for_promotion(
        &self,
        side: &Expression<'ast>,
        side_str: &mut String,
        promoted: crate::type_inference::IntType,
    ) -> bool {
        use crate::type_inference::IntType as It;
        if !matches!(side, Expression::Literal { value: crate::parser::Literal::Int(_), .. }) {
            return false;
        }
        let sources: &[It] = match promoted {
            It::I32 => &[It::I64],
            It::U32 => &[It::U64, It::I32],
            It::I64 => &[It::I32],
            _ => &[],
        };
        let Some(from) = sources.iter().copied().find(|f| self.ends_with_printed_int(side, *f)) else {
            return false;
        };
        side_str.truncate(side_str.len() - from.rust_suffix().len() - 1);
        side_str.push('_');
        side_str.push_str(promoted.rust_suffix());
        self.note_printed_literal(side, Some(promoted.rust_suffix()));
        true
    }

    /// The integer surface declares `method` to return the receiver's own type (`fn wrapping_mul(self, rhs: T) -> T`).
    pub(in crate::codegen::rust) fn integer_method_returns_receiver(&self, method: &str) -> bool {
        self.core_surface().numeric_method_returns_receiver(false, method)
    }

    /// Some numeric literal inside the expression was printed with a suffix of `width`.
    pub(in crate::codegen::rust) fn contains_printed(&self, expr: &Expression<'ast>, width: BaseType) -> bool {
        if let Some(fact) = self.printed_fact(expr) {
            return fact == Some(width);
        }
        let mut found = false;
        for_each_operand(expr, &mut |e| found = found || self.contains_printed(e, width.clone()));
        found
    }
}

/// Call `f` on each direct sub-expression the printer emits as part of `expr`'s text.
fn for_each_operand<'a, 'ast>(expr: &'a Expression<'ast>, f: &mut dyn FnMut(&'a Expression<'ast>)) {
    match expr {
        Expression::Binary { left, right, .. } => {
            f(left);
            f(right);
        }
        Expression::Unary { operand, .. } => f(operand),
        Expression::Cast { expr, .. } => f(expr),
        Expression::FieldAccess { object, .. } => f(object),
        Expression::Index { object, index, .. } => {
            f(object);
            f(index);
        }
        Expression::Call { function, arguments, .. } => {
            f(function);
            arguments.iter().for_each(|(_, a)| f(a));
        }
        Expression::MethodCall { object, arguments, .. } => {
            f(object);
            arguments.iter().for_each(|(_, a)| f(a));
        }
        Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements.iter().for_each(|e| f(e)),
        Expression::Range { start, end, .. } => {
            f(start);
            f(end);
        }
        Expression::TryOp { expr, .. } | Expression::Await { expr, .. } => f(expr),
        Expression::Closure { body, .. } | Expression::Scope { body, .. } => f(body),
        Expression::MacroInvocation { args, .. } => args.iter().for_each(|a| f(a)),
        Expression::StructLiteral { fields, .. } => fields.iter().for_each(|(_, v)| f(v)),
        Expression::MapLiteral { pairs, .. } => pairs.iter().for_each(|(k, v)| {
            f(k);
            f(v);
        }),
        _ => {}
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// How an argument was just printed and what type it has, for the numeric formal coercions.
    pub(in crate::codegen::rust) fn arg_facts(&self, arg: &Expression<'ast>) -> crate::codegen::rust::type_casting::ArgFacts {
        crate::codegen::rust::type_casting::ArgFacts {
            trailing: self.trailing_printed_width(arg),
            has_i64_literal: self.contains_printed(arg, BaseType::I64),
            is_text: self.infer_expression_type(arg).is_some_and(|t| crate::codegen::rust::types::is_windjammer_text_type(&t)),
        }
    }

    /// Coerces a printed argument into a numeric `formal` (usize, i32, i64, u32) from its type, class and printed widths.
    pub(in crate::codegen::rust) fn coerce_numeric_arg(&self, arg: &Expression<'ast>, arg_str: &mut String, formal: Option<&Type>) {
        let arg_ty = self.infer_expression_type(arg);
        let mixed_int = Some(self.int_type_for_mixed_int_codegen(arg));
        let facts = &mut self.arg_facts(arg);
        crate::codegen::rust::type_casting::apply_numeric_formal_coercions(arg, arg_str, facts, formal, arg_ty.as_ref(), mixed_int);
    }

    /// Coerces a printed struct-literal field value into its declared numeric field type.
    pub(in crate::codegen::rust) fn coerce_struct_field_value(&self, expr: &Expression<'ast>, expr_str: &mut String, field_type: &Type) {
        let arg_ty = self.infer_expression_type(expr);
        let facts = &mut self.arg_facts(expr);
        crate::codegen::rust::type_casting::coerce_struct_field_numeric(expr, expr_str, facts, field_type, arg_ty.as_ref());
    }

    /// Coerces a printed method-call argument into a `usize` formal, then an `i32` one (signature-driven path).
    pub(in crate::codegen::rust) fn coerce_usize_then_i32_arg(&self, arg: &Expression<'ast>, arg_str: &mut String, formal: Option<&Type>) {
        use crate::codegen::rust::type_casting as tc;
        let facts = &mut self.arg_facts(arg);
        tc::coerce_arg_str_for_usize_formal(Some(self), arg, arg_str, facts, formal, self.arg_expression_already_usize(arg));
        let arg_ty = self.infer_expression_type(arg);
        let mixed_int = Some(self.int_type_for_mixed_int_codegen(arg));
        tc::coerce_arg_str_for_i32_formal(arg, arg_str, facts, formal, arg_ty.as_ref(), mixed_int);
    }

    /// Coerces a printed argument into an `i32`, `i64` or `u32` formal, in that order, sharing one set of facts.
    pub(in crate::codegen::rust) fn coerce_sized_int_arg(
        &self,
        arg: &Expression<'ast>,
        arg_str: &mut String,
        facts: &mut crate::codegen::rust::type_casting::ArgFacts,
        formal: Option<&Type>,
    ) {
        use crate::codegen::rust::type_casting as tc;
        let arg_ty = self.infer_expression_type(arg);
        let mixed_int = Some(self.int_type_for_mixed_int_codegen(arg));
        tc::coerce_arg_str_for_i32_formal(arg, arg_str, facts, formal, arg_ty.as_ref(), mixed_int);
        tc::coerce_arg_str_for_i64_formal(arg, arg_str, facts, formal, arg_ty.as_ref(), mixed_int);
        tc::coerce_arg_str_for_u32_formal(arg, arg_str, facts, formal, arg_ty.as_ref(), mixed_int);
    }
}

#[cfg(test)]
mod tests {
    use super::outer_cast;

    #[test]
    fn only_a_cast_of_the_whole_expression_is_read() {
        assert_eq!(outer_cast("((xs.len() as i32))"), Some("i32"));
        assert_eq!(outer_cast("(a + b) as i32"), Some("i32"));
        assert_eq!(outer_cast("f(n as i32)"), None);
        assert_eq!(outer_cast("(a as i32).max(b as i32)"), None);
    }
}
