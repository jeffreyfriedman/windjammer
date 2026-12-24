//! `WJ0003` for integers (ADR-0015): an integer given to a type that cannot hold all of its values, without a cast, and
//! a constant that does not fit where it is stored or what it is cast to.
//!
//! A slot is a parameter, a field, an annotated `let`, a constant, a return, an assignment or a list element whose type
//! is declared. The value's type is known from declarations too (`types.rs`); a value of unknown type is never judged.
//! `usize` into `int` is not a narrowing here: a length always fits. The fix writes the cast (`n as u8`), and the cast
//! is then checked when the program runs. `wj check` and the build gates run this same check, so a program gets one
//! verdict on both.

mod decls;
mod types;

use super::dep_sources::DepSource;
use super::front::Parsed;
use super::semantic::Index;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::parser::{Expression, SpanSnapshot};
use crate::type_inference::int_conversion_table::{
    does_not_fit, is_lossless, written_name, IntWidth,
};
use crate::type_inference::int_values::range;
use std::cell::OnceCell;

/// `dependencies`: the Windjammer packages the program depends on, whose declarations count as the program's own do.
pub fn run(parsed: &[&Parsed], idx: &Index, dependencies: &[DepSource], out: &mut Vec<Diagnostic>) {
    let decls = decls::Decls::of(parsed, dependencies);
    for p in parsed {
        let six = SourceIndex::new(p.file.clone(), &p.text);
        let report = Report {
            file: p,
            ix: &six,
            spans: OnceCell::new(),
            out: &mut *out,
        };
        types::Walk::new(&decls, idx.declared.as_ref(), p, report).run();
    }
}

struct Report<'a, 'o> {
    file: &'a Parsed,
    ix: &'a SourceIndex<'a>,
    /// Where each expression stands in the text, read when the first diagnostic needs it.
    spans: OnceCell<SpanSnapshot>,
    out: &'o mut Vec<Diagnostic>,
}

/// A conversion the language makes on its own: every value fits, or it is a length.
fn implicit(from: IntWidth, to: IntWidth) -> bool {
    is_lossless(from, to) || (from == IntWidth::Usize && to == IntWidth::I64)
}

impl Report<'_, '_> {
    fn span(&self, e: &Expression<'_>) -> Option<Span> {
        let at = self
            .spans
            .get_or_init(|| self.file.parser.span_snapshot())
            .expr(e)?;
        Some(self.ix.span(at.byte_start, at.byte_end))
    }

    /// `value` is a `from` stored in a `to`.
    fn narrowed(&mut self, value: &Expression<'_>, from: IntWidth, to: IntWidth, slot: &str) {
        let (from, to) = (written_name(from.rust_name()), written_name(to.rust_name()));
        let d = Diagnostic::error(
            "WJ0003",
            format!("mismatched types: expected `{to}`, found `{from}`{slot}"),
        );
        let Some((span, text)) = self
            .span(value)
            .and_then(|sp| Some((sp.clone(), self.ix.text().get(sp.byte_start..sp.byte_end)?)))
        else {
            self.out
                .push(d.with_help(format!("convert it: write `as {to}` after the value")));
            return;
        };
        let compound = matches!(
            value,
            Expression::Binary { .. } | Expression::Unary { .. } | Expression::Range { .. }
        );
        let cast = if compound && !in_parentheses(text) {
            format!("({text}) as {to}")
        } else {
            format!("{text} as {to}")
        };
        let help =
            format!("convert it: `{cast}`; the program stops there if the value does not fit");
        let fix = replace(&span, cast);
        self.out.push(
            d.at(span.with_label(format!("this `{from}` may not fit in `{to}`")))
                .with_help(help)
                .with_fix(fix),
        );
    }

    /// The constant `value` is `n`, which `to` cannot hold.
    fn does_not_fit(&mut self, value: &Expression<'_>, n: i128, to: IntWidth) {
        let (low, high) = range(to);
        let mut d = Diagnostic::error("WJ0003", does_not_fit(&n.to_string(), to.rust_name()));
        let to = written_name(to.rust_name());
        if let Some(sp) = self.span(value) {
            d = d.at(sp.with_label(format!("this is {n}")));
        }
        let help = format!("`{to}` holds {low} to {high}; to keep only the low bits on purpose, write `wrapping_as::<{to}>()`");
        self.out.push(d.with_help(help));
    }
}

/// Whether one pair of parentheses holds all of `text`: `(a + b)`, not `(a) + (b)`.
fn in_parentheses(text: &str) -> bool {
    let mut depth = 0usize;
    text.starts_with('(')
        && text.char_indices().all(|(i, c)| {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth > 0 || i + 1 == text.len()
        })
}

fn replace(span: &Span, replacement: String) -> Fix {
    Fix {
        description: format!("write `{replacement}`"),
        applicability: Applicability::MachineApplicable,
        edits: vec![Edit {
            span: Span {
                label: None,
                ..span.clone()
            },
            replacement,
        }],
    }
}
