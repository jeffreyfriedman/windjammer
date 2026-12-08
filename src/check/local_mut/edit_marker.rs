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
/// Two `edit` arguments of one call reach the same place (`f(edit a, edit a)`, `f(edit p, edit p.x)`).
pub const CODE_OVERLAP: &str = "WJ0219";
/// `&mut x` outside an argument (`let r = &mut x`): Windjammer source names the place itself.
pub const CODE_LOCAL_REF: &str = "WJ0220";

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
    /// Two marked arguments of one call overlap (`other` is the earlier one's text position, for the label).
    Overlap { callee: String, other: usize },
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
            if want && self.is_marked(a) {
                // `|x| add(edit x)`: a closure's own parameter is changed by the call (WJ0212 when the closure is a value)
                self.closure_parameter_lent(a, callee);
            }
            if want && !self.is_marked(a) && !old {
                self.finding(EditIssue::Missing { callee: callee.to_string() }, a);
            } else if !want && self.is_marked(a) {
                self.finding(EditIssue::Unexpected { callee: callee.to_string() }, a);
            }
        }
        // two marked places of one call may not overlap: the callee would see one place under two names
        let marked_paths: Vec<(&Expression<'_>, Vec<Seg>)> = arguments
            .iter()
            .filter(|(_, a)| self.is_marked(a))
            .filter_map(|(_, a)| match a {
                Expression::Unary { operand, .. } => place_path(operand).map(|p| (*a, p)),
                _ => None,
            })
            .collect();
        for (j, (a, pa)) in marked_paths.iter().enumerate() {
            if let Some((b, _)) = marked_paths[..j].iter().find(|(_, pb)| overlaps(pa, pb)) {
                self.finding(EditIssue::Overlap { callee: callee.to_string(), other: addr(b) }, a);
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

/// One step of a place: a field, a literal index or an index known only at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Name(String),
    Literal(String),
    Dynamic,
}

/// `a.b[2].c` as `[a, b, 2, c]`; `None` when the expression is not a place.
fn place_path(e: &Expression<'_>) -> Option<Vec<Seg>> {
    match e {
        Expression::Identifier { name, .. } => Some(vec![Seg::Name(name.clone())]),
        Expression::FieldAccess { object, field, .. } => {
            let mut p = place_path(object)?;
            p.push(Seg::Name(field.to_string()));
            Some(p)
        }
        Expression::Index { object, index, .. } => {
            let mut p = place_path(object)?;
            p.push(match index {
                Expression::Literal { value: crate::parser::Literal::Int(n), .. } => Seg::Literal(n.to_string()),
                _ => Seg::Dynamic,
            });
            Some(p)
        }
        _ => None,
    }
}

/// One path is a prefix of the other, where a run-time index may equal any index.
fn overlaps(a: &[Seg], b: &[Seg]) -> bool {
    a.iter().zip(b).all(|(x, y)| match (x, y) {
        (Seg::Dynamic, Seg::Literal(_) | Seg::Dynamic) | (Seg::Literal(_), Seg::Dynamic) => true,
        _ => x == y,
    })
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
                // `p |> add`: a pipe has no place for the marker, so the call is written out
                let piped = !is_argument_position(ix, at.byte_start);
                let help = if piped {
                    format!("a pipe passes a value: call it directly, `{callee}(edit {place})`, to let `{callee}` change `{place}`")
                } else {
                    format!("write `edit {place}` to let `{callee}` change it, or pass a copy (`let mut b = {place}`, then `edit b`)")
                };
                let d = Diagnostic::error(CODE, format!("`{callee}` changes `{place}`, so the call says `edit`"))
                    .at(at.with_label(format!("`{callee}` takes this argument as `edit`")))
                    .with_help(help)
                    .with_note(NOTE);
                if f.place && !piped {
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
                    out.push(local_ref(ix, s, &place, at));
                    continue;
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
            EditIssue::Overlap { callee, other } => {
                let Some(at) = at() else { continue };
                let mut d = Diagnostic::error(CODE_OVERLAP, format!("`{callee}` is given `{place}` twice: two `edit` arguments reach the same place"))
                    .at(at.with_label("overlaps an earlier `edit` argument"))
                    .with_help("pass each place once; for two elements of one list use literal indices, `v.swap(i, j)`, or a copy (`let mut b = ..`, then `edit b`)")
                    .with_note("inside the call each `edit` parameter is the only name for its place");
                if let Some(o) = p.parser.span_at_address(*other) {
                    d = d.with_secondary(ix.span(o.byte_start, o.byte_end).with_label("the earlier `edit` argument"));
                }
                d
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

/// WJ0220: `&mut x` outside an argument. For `let r = &mut x` with `x` a variable or a field path and `r` never
/// declared again or pointed elsewhere in its block, the fix drops the line and names `x` wherever `r` (or `*r`) was
/// used: the program then changes `x` itself, which is what it did through `r`.
fn local_ref(ix: &SourceIndex<'_>, s: &crate::parser::span_log::NodeSpan, place: &str, at: Span) -> Diagnostic {
    let d = Diagnostic::error(CODE_LOCAL_REF, format!("`&mut` is not written in Windjammer: use `{place}` itself"))
        .at(at.with_label("written `&mut`"))
        .with_help(format!("write `{place}` where the reference was used; to let a function change it, pass `edit {place}`"))
        .with_note("a place is changed by naming it; only a call's `edit` argument lends it");
    match inline_local_ref(ix.text(), s.byte_start, s.byte_end, place) {
        Some(edits) => d.with_fix(Fix {
            description: format!("use `{place}` instead of the reference"),
            applicability: Applicability::MachineApplicable,
            edits: edits.into_iter().map(|(a, b, r)| Edit { span: ix.span(a, b), replacement: r }).collect(),
        }),
        None => d,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte edits for the `local_ref` fix, or `None` when the rewrite is not certainly the same program.
fn inline_local_ref(text: &str, start: usize, end: usize, place: &str) -> Option<Vec<(usize, usize, String)>> {
    if !place.split('.').all(|w| !w.is_empty() && w.chars().all(is_word)) {
        return None; // an element `&mut v[i]` names a different place when `i` changes later
    }
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let head = text[line_start..start].trim();
    let rest = head.strip_prefix("let ")?.trim_start();
    let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
    let name: String = rest.chars().take_while(|c| is_word(*c)).collect();
    let after = rest[name.len()..].trim();
    if name.is_empty() || !(after == "=" || (after.starts_with(':') && after.ends_with('='))) || !text[end..].starts_with(|c: char| c == '\n' || c == '\r') {
        return None;
    }
    // the block that holds the `let`: up to the `}` that closes it
    let mut depth = 0i32;
    let mut close = text.len();
    for (i, c) in text[end..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => {
                close = end + i;
                break;
            }
            '}' => depth -= 1,
            _ => {}
        }
    }
    let body = &text[end..close];
    let mut edits = vec![(line_start, end + 1, String::new())];
    let mut i = 0;
    while i < body.len() {
        let prev = body[..i].chars().next_back();
        if body[i..].starts_with(name.as_str()) && !prev.is_some_and(|p| is_word(p) || p == '.') && !body[i + name.len()..].starts_with(is_word) {
            let before = body[..i].trim_end();
            let tail = body[i + name.len()..].trim_start();
            let starred = prev == Some('*') && !body[..i - 1].trim_end().ends_with(|c: char| is_word(c) || c == ')' || c == ']');
            if before.ends_with("let") || before.ends_with("mut") || before.ends_with("for") || (!starred && tail.starts_with('=') && !tail.starts_with("==")) {
                return None; // declared again, or pointed at another place
            }
            let from = if starred { end + i - 1 } else { end + i };
            edits.push((from, end + i + name.len(), place.to_string()));
            i += name.len();
            continue;
        }
        i += body[i..].chars().next().map_or(1, char::len_utf8);
    }
    Some(edits)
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
    let same_line = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let insert = if same_line.trim().is_empty() {
        let next_line = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or("");
        let indent: String = next_line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let indent = if indent.is_empty() { "    ".to_string() } else { indent };
        Edit { span: ix.span(open + 1, open + 1), replacement: format!("\n{indent}let mut {n} = {n}") }
    } else {
        // the body goes on after `{` (`fn f(mut n: int) { n += 1 }`): the copy gets its own line and the body the next
        let line_start = text[..open].rfind('\n').map_or(0, |i| i + 1);
        let outer: String = text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let gap = same_line.len() - same_line.trim_start().len();
        Edit { span: ix.span(open + 1, open + 1 + gap), replacement: format!("\n{outer}    let mut {n} = {n}\n{outer}    ") }
    };
    Some(vec![Edit { span: ix.span(s.byte_start, s.byte_start + mut_len + after_mut), replacement: String::new() }, insert])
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
