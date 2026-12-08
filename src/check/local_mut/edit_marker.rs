//! WJ0218: the explicit parameter marker `edit` (0.50.0, `docs/language-guide/edit-parameters.md`).
//!
//! A function changes its caller's variable only through a parameter declared `edit`, and every call says so at the
//! argument: `fn bump(edit n: int)`, `bump(edit a)`. One code covers the rule's refusals, each with its rewrite:
//!
//! - `param-write-unmarked`: a parameter declared without `edit` is changed by the body;
//! - `edit-arg-missing` / `edit-arg-unexpected`: the call's marker does not match the declaration;
//! - `edit-arg-not-a-place`: `edit` marks something that is not a variable, a field or an element;
//! - `rebind-param`: `p = &mut x` points a parameter at another place;
//! - the old forms `f(&mut a)`, `x: &mut T` and `mut x: T`.
//!
//! Every decision reads declarations (the parameter's marker, and for `Q::up(q)` whether `up` changes `self`), never
//! the callee's body, so `wj check`, `wj run` and `wj build` refuse the same programs (ADR-0030). An `edit` argument
//! whose root is an immutable `let` is WJ0051, which the same walk reports.

use super::walk::{place_root, Found, Kind, Walker};
use crate::check::front::Parsed;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::parser::ast::core::{Expression, Item, Parameter};
use crate::parser::{SourceLocation, Type, UnaryOp};

/// The registry code.
pub const CODE: &str = "WJ0218";

const NOTE: &str = "a function changes its caller's variable only through an `edit` parameter, and the call says `edit` too";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditIssue {
    /// The callee's parameter is `edit`, the argument is not marked.
    Missing { callee: String },
    /// The argument is marked, the callee's parameter is not `edit` (or a macro only reads).
    Unexpected { callee: String },
    /// `edit` marks something that is not a place.
    NotAPlace,
    /// `f(&mut a)`, the old spelling of a marked argument (an argument is told from the source text).
    OldMutRef,
    /// `p = &mut x` with `p` a parameter: a parameter stays the caller's place (or its own value); it is never
    /// pointed at another place.
    Rebind { param: String },
}

#[derive(Debug, Clone)]
pub struct EditFinding {
    pub issue: EditIssue,
    /// Address of the argument expression (the `Unary` for a marked one), for its true span.
    pub expr: usize,
    /// Address of the marked operand (`Unary`'s operand), for the marker's own span.
    pub operand: usize,
    /// Fallback position: the place's root name and its location.
    pub root: Option<(String, SourceLocation)>,
    /// The (unmarked) argument is a place, so `edit` can be added to it.
    pub place: bool,
}

fn addr(e: &Expression<'_>) -> usize {
    e as *const Expression<'_> as *const () as usize
}

impl Walker<'_> {
    /// `e` is an argument marked `edit` (not an old `&mut a`).
    pub(super) fn is_marked(&self, e: &Expression<'_>) -> bool {
        matches!(e, Expression::Unary { op: UnaryOp::MutRef, location: Some(l), .. } if self.edit_markers.contains(&(l.line, l.column)))
    }

    fn finding(&mut self, issue: EditIssue, e: &Expression<'_>) {
        let operand = match e {
            Expression::Unary { op: UnaryOp::MutRef, operand, .. } => operand,
            other => other,
        };
        let root = place_root(operand).map(|(n, l)| (n.to_string(), l.clone()));
        let place = self.is_place(operand);
        self.edits.push(EditFinding { issue, expr: addr(e), operand: addr(operand), root, place });
    }

    /// Match a resolved call's arguments against its declared markers (`marked`, by position).
    pub(super) fn check_marks(&mut self, marked: &[bool], callee: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        if !self.check_edit {
            return;
        }
        for (i, (_, a)) in arguments.iter().enumerate() {
            let Some(&want) = marked.get(i) else { continue };
            let old = matches!(a, Expression::Unary { op: UnaryOp::MutRef, .. }) && !self.is_marked(a);
            if want && !self.is_marked(a) && !old {
                self.finding(EditIssue::Missing { callee: callee.to_string() }, a);
            } else if !want && self.is_marked(a) {
                self.finding(EditIssue::Unexpected { callee: callee.to_string() }, a);
            }
        }
    }

    /// A macro only reads its arguments.
    pub(super) fn macro_arguments(&mut self, name: &str, args: &[&Expression<'_>]) {
        if !self.check_edit {
            return;
        }
        for a in args {
            if self.is_marked(a) {
                self.finding(EditIssue::Unexpected { callee: format!("{name}!") }, a);
            }
        }
    }

    /// A `&mut` node: a marked argument must mark a place; anything else is the old `&mut x`.
    pub(super) fn mut_ref(&mut self, e: &Expression<'_>) {
        if !self.check_edit {
            return;
        }
        let Expression::Unary { operand, .. } = e else { return };
        if self.is_marked(e) {
            if !self.is_place(operand) {
                self.finding(EditIssue::NotAPlace, e);
            }
        } else if addr(e) != self.iterable {
            // the span decides whether it is written `&mut` (diagnostics below): `for p in mut v` is not
            self.finding(EditIssue::OldMutRef, e);
        }
    }

    /// `p = &mut x` where `p` is a parameter (WJ0218 `rebind-param`); a whole value `p = P { .. }` is an ordinary write.
    pub(super) fn rebind(&mut self, target: &Expression<'_>, value: &Expression<'_>) {
        if !self.check_edit || self.is_marked(value) || !matches!(value, Expression::Unary { op: UnaryOp::MutRef, .. }) {
            return;
        }
        let Expression::Identifier { name, .. } = target else { return };
        if self.lookup(name).is_some_and(|i| self.bindings[i].param.is_some()) {
            self.finding(EditIssue::Rebind { param: name.to_string() }, value);
        }
    }

    /// A local, a field or an element (not a range of them), rooted at a binding or `self`.
    fn is_place(&self, e: &Expression<'_>) -> bool {
        match e {
            Expression::Identifier { name, .. } => name == "self" || self.lookup(name).is_some(),
            Expression::FieldAccess { object, .. } => self.is_place(object),
            Expression::Index { object, index, .. } => !matches!(index, Expression::Range { .. }) && self.is_place(object),
            _ => false,
        }
    }
}

fn text<'t>(ix: &'t SourceIndex<'_>, s: &crate::parser::span_log::NodeSpan) -> &'t str {
    ix.text().get(s.byte_start..s.byte_end).unwrap_or("")
}

/// The source byte before a span, skipping blanks: `(` or `,` (or a label's `:`) means the span is an argument.
fn is_argument_position(ix: &SourceIndex<'_>, start: usize) -> bool {
    let before = ix.text()[..start].trim_end();
    before.ends_with('(') || before.ends_with(',') || before.ends_with(':')
}

/// WJ0218 diagnostics for one file's call and expression findings.
pub(super) fn diagnostics(findings: &[EditFinding], p: &Parsed, ix: &SourceIndex<'_>, loc: &crate::check::locate::Locator<'_>, out: &mut Vec<Diagnostic>) {
    for f in findings {
        let span = p.parser.span_at_address(f.expr);
        let operand = p.parser.span_at_address(f.operand);
        let at = || -> Option<Span> {
            match (&span, &f.root) {
                (Some(s), _) => Some(ix.span(s.byte_start, s.byte_end)),
                (None, Some((name, l))) => loc.word(l, name),
                _ => None,
            }
        };
        let place = operand.as_ref().map(|s| text(ix, s).to_string()).or_else(|| f.root.as_ref().map(|r| r.0.clone())).unwrap_or_else(|| "it".to_string());
        let d = match &f.issue {
            EditIssue::Missing { callee } => {
                let Some(at) = at() else { continue };
                let insert = ix.span(at.byte_start, at.byte_start);
                let d = Diagnostic::error(CODE, format!("`{callee}` changes `{place}`, so the call says `edit`"))
                    .at(at.with_label(format!("`{callee}` takes this argument as `edit`")))
                    .with_help(format!("write `edit {place}` to let `{callee}` change it, or pass a copy (`let mut b = {place}`, then `edit b`)"))
                    .with_note(NOTE);
                if f.place {
                    d.with_fix(Fix {
                        description: format!("mark `{place}` with `edit`"),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit { span: insert, replacement: "edit ".to_string() }],
                    })
                } else {
                    d
                }
            }
            EditIssue::Unexpected { callee } => {
                let Some(at) = at() else { continue };
                let reads = if callee.ends_with('!') { format!("`{callee}` only reads its arguments") } else { format!("`{callee}` does not change this argument") };
                let mut d = Diagnostic::error(CODE, format!("{reads}: drop `edit`")).at(at.clone().with_label("marked `edit` here")).with_note(NOTE);
                if let Some(o) = &operand {
                    d = d.with_fix(Fix {
                        description: "drop `edit`".to_string(),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit { span: ix.span(at.byte_start, o.byte_start), replacement: String::new() }],
                    });
                }
                d
            }
            EditIssue::NotAPlace => {
                let Some(at) = at() else { continue };
                Diagnostic::error(CODE, format!("`edit` marks a place (a variable, a field or an element); `{place}` is not one"))
                    .at(at.with_label("not a place"))
                    .with_help(format!("bind it first: `let mut v = {place}`, then pass `edit v`"))
                    .with_note(NOTE)
            }
            EditIssue::OldMutRef => {
                let (Some(s), Some(o)) = (&span, &operand) else { continue };
                let written = text(ix, s);
                if !written.starts_with('&') {
                    continue; // `for p in mut v`, or a node the parser made for another form
                }
                let at = ix.span(s.byte_start, s.byte_end);
                if !is_argument_position(ix, s.byte_start) {
                    continue; // a local `let r = &mut x` is outside this rule (and `p = &mut x` is `Rebind`)
                }
                Diagnostic::error(CODE, format!("`&mut` is the old spelling of a changed argument: write `edit {place}`"))
                    .at(at.with_label("written `&mut`"))
                    .with_note(NOTE)
                    .with_fix(Fix {
                        description: format!("write `edit {place}`"),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit { span: ix.span(s.byte_start, o.byte_start), replacement: "edit ".to_string() }],
                    })
            }
            EditIssue::Rebind { param: n } => {
                let Some(at) = at() else { continue };
                Diagnostic::error(CODE, format!("parameter `{n}` cannot be pointed at another place: assign it a value"))
                    .at(at.with_label("a reference assigned to a parameter"))
                    .with_help(format!("write `{n} = {place}` to copy the value in (for an `edit` parameter the caller sees it), or bind a new local"))
                    .with_note(NOTE)
            }
        };
        out.push(d);
    }
}

/// `param-write-unmarked`: the first change of a parameter declared without `edit`.
pub(super) fn param_write(f: &Found, p: &Parsed, ix: &SourceIndex<'_>, loc: &crate::check::locate::Locator<'_>) -> Option<Diagnostic> {
    debug_assert_eq!(f.binding.kind, Kind::Unmarked);
    let n = &f.binding.name;
    let ty = f.binding.ty.as_ref().map(|t| p.parser.type_to_string(t)).unwrap_or_else(|| "T".to_string());
    let at = loc.word(&f.at, n)?.with_label(super::label(f));
    let mut d = Diagnostic::error(CODE, format!("parameter `{n}` is changed but is not declared `edit`"))
        .at(at)
        .with_help(format!(
            "declare it `edit {n}: {ty}` and call with `edit` to change the caller's variable, or start the body with `let mut {n} = {n}` to change a private copy"
        ))
        .with_note(NOTE);
    // the migration's default (`wj fix`): the caller sees the change, as it did before 0.50.0
    if let Some(s) = f.binding.param.and_then(|(params, i)| p.parser.param_span_at_address(params, i)) {
        d = d.with_secondary(ix.span(s.byte_start, s.byte_end).with_label("declared without `edit`")).with_fix(Fix {
            description: format!("declare `edit {n}`"),
            applicability: Applicability::MachineApplicable,
            edits: vec![Edit { span: ix.span(s.byte_start, s.byte_start), replacement: "edit ".to_string() }],
        });
    }
    Some(d)
}

/// `mut n: T` -> `n: T` and `let mut n = n` as the body's first line: drop `mut` and insert the line after the body's
/// opening brace (the first `{` after the parameter list), indented like the line after it.
fn copy_edits(ix: &SourceIndex<'_>, s: &crate::parser::span_log::NodeSpan, n: &str) -> Option<Vec<Edit>> {
    let text = ix.text();
    let written = &text[s.byte_start..s.byte_end];
    let mut_len = written.len() - written.trim_start_matches("mut").len();
    let after_mut = written[mut_len..].len() - written[mut_len..].trim_start().len();
    let close = s.byte_end + text[s.byte_end..].find(')')?;
    let open = close + text[close..].find('{')?;
    let rest = &text[open + 1..];
    let next_line = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or("");
    let indent: String = next_line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let indent = if indent.is_empty() { "    ".to_string() } else { indent };
    Some(vec![
        Edit { span: ix.span(s.byte_start, s.byte_start + mut_len + after_mut), replacement: String::new() },
        Edit { span: ix.span(open + 1, open + 1), replacement: format!("\n{indent}let mut {n} = {n}") },
    ])
}

/// The old parameter forms in every declaration of a file: `x: &mut T` (fix: `edit x: T`) and `mut x: T`.
pub(super) fn declarations(p: &Parsed, ix: &SourceIndex<'_>, out: &mut Vec<Diagnostic>) {
    fn params(p: &Parsed, ix: &SourceIndex<'_>, ps: &[Parameter<'_>], out: &mut Vec<Diagnostic>) {
        for (i, param) in ps.iter().enumerate() {
            if param.name == "self" || param.pattern.is_some() {
                continue;
            }
            let Some(s) = p.parser.param_span_at_address(ps.as_ptr() as usize, i) else { continue };
            let at = ix.span(s.byte_start, s.byte_end);
            let written = text(ix, &s);
            let n = &param.name;
            if let Type::MutableReference(inner) = &param.type_ {
                let ty = written.split_once("&mut").map(|(_, t)| t.trim().to_string()).unwrap_or_else(|| p.parser.type_to_string(inner));
                out.push(
                    Diagnostic::error(CODE, format!("`{n}: &mut ..` is the old spelling of a changed parameter: write `edit {n}: {ty}`"))
                        .at(at.with_label("written `&mut`"))
                        .with_note(NOTE)
                        .with_fix(Fix {
                            description: format!("write `edit {n}: {ty}`"),
                            applicability: Applicability::MachineApplicable,
                            edits: vec![Edit { span: ix.span(s.byte_start, s.byte_end), replacement: format!("edit {n}: {ty}") }],
                        }),
                );
            } else if param.is_mutable && written.trim_start().starts_with("mut") {
                let mut d = Diagnostic::error(CODE, format!("a `mut` parameter is not a form: `{n}` changes either the caller's variable or a private copy"))
                    .at(at.with_label("declared `mut`"))
                    .with_help(format!("write `edit {n}` to change the caller's variable, or `{n}` with `let mut {n} = {n}` as the body's first line for a private copy"))
                    .with_note(NOTE);
                // `mut n` was a private copy: the same program is `n` and `let mut n = n` first in the body
                if let Some(edits) = copy_edits(ix, &s, n) {
                    d = d.with_fix(Fix { description: format!("copy `{n}` into `let mut {n} = {n}`"), applicability: Applicability::MachineApplicable, edits });
                }
                out.push(d);
            }
        }
    }
    fn items(p: &Parsed, ix: &SourceIndex<'_>, its: &[Item<'_>], out: &mut Vec<Diagnostic>) {
        for item in its {
            match item {
                Item::Function { decl, .. } => params(p, ix, &decl.parameters, out),
                Item::Impl { block, .. } => block.functions.iter().for_each(|f| params(p, ix, &f.parameters, out)),
                Item::Trait { decl, .. } => decl.methods.iter().for_each(|m| params(p, ix, &m.parameters, out)),
                Item::Mod { items: inner, .. } => items(p, ix, inner, out),
                _ => {}
            }
        }
    }
    items(p, ix, &p.program.items, out);
}
