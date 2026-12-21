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
use crate::type_classification::type_name_leaf;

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
    /// A marked argument reaches the place the method is called on (`receiver` is its address, for the label).
    ReceiverAlias { callee: String, receiver: usize },
}

impl EditIssue {
    /// The stable sub-kind within its code, in the JSON report (`kind`).
    pub fn kind(&self) -> &'static str {
        match self {
            EditIssue::Missing { .. } => "edit-arg-missing",
            EditIssue::Unexpected { .. } => "edit-arg-unexpected",
            EditIssue::NotAPlace => "edit-arg-not-a-place",
            EditIssue::OldMutRef => "old-mut-ref-arg",
            EditIssue::Rebind { .. } => "rebind-param",
            EditIssue::Overlap { .. } => "edit-args-overlap",
            EditIssue::ReceiverAlias { .. } => "receiver-alias",
        }
    }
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
            Expression::Unary {
                op: UnaryOp::MutRef,
                operand,
                ..
            } => operand,
            other => other,
        };
        let root = place_root(operand).map(|(n, l)| (n.to_string(), l.clone()));
        let place = self.is_place(operand);
        self.edits.push(EditFinding {
            issue,
            expr: addr(e),
            operand: addr(operand),
            root,
            place,
        });
    }

    /// Match a resolved call's arguments against its declared markers (`marked`, by position). `receiver`: the value
    /// a method is called on, which may not be the place of an `edit` argument either (WJ0219).
    pub(super) fn check_marks(
        &mut self,
        marked: &[bool],
        callee: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
        receiver: Option<&Expression<'_>>,
    ) {
        if !self.check_edit {
            return;
        }
        for (i, (_, a)) in arguments.iter().enumerate() {
            let Some(&want) = marked.get(i) else { continue };
            let old = matches!(
                a,
                Expression::Unary {
                    op: UnaryOp::MutRef,
                    ..
                }
            ) && !self.is_marked(a);
            if want && self.is_marked(a) {
                // `|x| add(edit x)`: a closure's own parameter is changed by the call (WJ0212 when the closure is a value)
                self.closure_parameter_lent(a, callee);
            }
            if want && !self.is_marked(a) && !old {
                self.finding(
                    EditIssue::Missing {
                        callee: callee.to_string(),
                    },
                    a,
                );
            } else if !want && self.is_marked(a) {
                self.finding(
                    EditIssue::Unexpected {
                        callee: callee.to_string(),
                    },
                    a,
                );
            }
        }
        // an argument past the declared parameters (a variadic std call) takes no marker either
        for (_, a) in arguments.iter().skip(marked.len()) {
            if self.is_marked(a) {
                self.finding(
                    EditIssue::Unexpected {
                        callee: callee.to_string(),
                    },
                    a,
                );
            }
        }
        self.check_overlaps(callee, arguments, receiver);
    }

    /// A call whose callee no single declaration decides (a std function or method, a constructor, a name two
    /// declarations disagree on, a receiver of unknown type): an `edit` argument is refused unless some declaration of
    /// that name (the program's, or for a method the core types') marks its position. Nothing is required of an
    /// unmarked argument. Two `edit` places of the call may never overlap, whatever the callee (WJ0219).
    pub(super) fn check_undecided(
        &mut self,
        has_self: bool,
        callee: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
        receiver: Option<&Expression<'_>>,
    ) {
        if !self.check_edit {
            return;
        }
        let leaf = type_name_leaf(callee);
        let mut known = self.facts.marks_by_name(has_self, callee).to_vec();
        if known.is_empty()
            && !self.facts.declares_name(callee)
            && leaf.starts_with(|c: char| c.is_lowercase())
        {
            // a function or method no file of the program declares. A method called on a value of unknown type
            // (`[1, 2].contains(edit a)`) follows the core types' declarations of that name: it changes only what one
            // of them declares `&mut`.
            let core = if has_self {
                self.facts
                    .core
                    .and_then(|core| core.method_marks_by_name(leaf))
            } else {
                None
            };
            let Some(core) = core else {
                // declared nowhere this check reads (`std::mem::swap`, `Rc::make_mut`, another crate's function,
                // `io::stdin().read_line(edit line)`): which arguments it changes is not known here, so its markers are
                // not checked. Its `edit` places may still not overlap, whatever it declares (WJ0219).
                self.check_overlaps(leaf, arguments, receiver);
                return;
            };
            known = core;
        }
        if !has_self {
            // `Q::up(q, ..)` may be a method called with its receiver first, which is marked when `up` changes it
            let method = self.facts.marks_by_name(true, callee);
            if self.facts.has_method_named(callee) {
                let shifted: Vec<bool> = std::iter::once(true)
                    .chain(method.iter().copied())
                    .collect();
                known.resize(known.len().max(shifted.len()), false);
                shifted.iter().enumerate().for_each(|(i, m)| known[i] |= m);
            }
        }
        for (i, (_, a)) in arguments.iter().enumerate() {
            if self.is_marked(a) && !known.get(i).copied().unwrap_or(false) {
                self.finding(
                    EditIssue::Unexpected {
                        callee: type_name_leaf(callee).to_string(),
                    },
                    a,
                );
            }
        }
        self.check_overlaps(type_name_leaf(callee), arguments, receiver);
    }

    /// Two marked places of one call may not overlap, and neither may the receiver and a marked place: the callee
    /// would see one place under two names. This reads only the call's own arguments, so it holds for every callee,
    /// declared or not.
    pub(super) fn check_overlaps(
        &mut self,
        callee: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
        receiver: Option<&Expression<'_>>,
    ) {
        if !self.check_edit {
            return;
        }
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
                self.finding(
                    EditIssue::Overlap {
                        callee: callee.to_string(),
                        other: addr(b),
                    },
                    a,
                );
            }
        }
        // `b.take_from(edit b)`, `self.f(edit self.n)`, `Q::f(q, edit q)`: a marked receiver is one of the arguments
        let Some(r) = receiver.filter(|r| !self.is_marked(r)) else {
            return;
        };
        let r = match r {
            Expression::Unary {
                op: UnaryOp::Ref,
                operand,
                ..
            } => *operand,
            other => other,
        };
        let Some(pr) = place_path(r) else { return };
        for (a, pa) in &marked_paths {
            if overlaps(pa, &pr) {
                self.finding(
                    EditIssue::ReceiverAlias {
                        callee: callee.to_string(),
                        receiver: addr(r),
                    },
                    a,
                );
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
                self.finding(
                    EditIssue::Unexpected {
                        callee: format!("{name}!"),
                    },
                    a,
                );
            }
        }
    }

    /// A `&mut` node: a marked argument must mark a place; anything else is the old `&mut x`.
    pub(super) fn mut_ref(&mut self, e: &Expression<'_>) {
        if !self.check_edit {
            return;
        }
        let Expression::Unary { operand, .. } = e else {
            return;
        };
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
        if !self.check_edit
            || self.is_marked(value)
            || !matches!(
                value,
                Expression::Unary {
                    op: UnaryOp::MutRef,
                    ..
                }
            )
        {
            return;
        }
        let Expression::Identifier { name, .. } = target else {
            return;
        };
        if self
            .lookup(name)
            .is_some_and(|i| self.bindings[i].param.is_some())
        {
            self.finding(
                EditIssue::Rebind {
                    param: name.to_string(),
                },
                value,
            );
        }
    }

    /// A local, a field or an element (not a range of them), rooted at a binding or `self`.
    fn is_place(&self, e: &Expression<'_>) -> bool {
        match e {
            Expression::Identifier { name, .. } => name == "self" || self.lookup(name).is_some(),
            Expression::FieldAccess { object, .. } => self.is_place(object),
            Expression::Index { object, index, .. } => {
                !matches!(index, Expression::Range { .. }) && self.is_place(object)
            }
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
                Expression::Literal {
                    value: crate::parser::Literal::Int(n),
                    ..
                } => Seg::Literal(n.to_string()),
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
    (before.ends_with('(') || before.ends_with(',') || before.ends_with(':'))
        && open_bracket(before) == Some('(')
}

/// The innermost bracket still open at the end of `before` (`(`, `[` or `{`), skipping string literals.
fn open_bracket(before: &str) -> Option<char> {
    let mut stack = Vec::new();
    let mut in_str = false;
    let mut prev = ' ';
    for c in before.chars() {
        if in_str {
            in_str = !(c == '"' && prev != '\\');
        } else {
            match c {
                '"' => in_str = true,
                '(' | '[' | '{' => stack.push(c),
                ')' | ']' | '}' => {
                    stack.pop();
                }
                _ => {}
            }
        }
        prev = if prev == '\\' && c == '\\' { ' ' } else { c };
    }
    stack.pop()
}

/// WJ0218 diagnostics for one file's call and expression findings.
pub(super) fn diagnostics(
    findings: &[EditFinding],
    p: &Parsed,
    ix: &SourceIndex<'_>,
    loc: &crate::check::locate::Locator<'_>,
    out: &mut Vec<Diagnostic>,
) {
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
        let place = operand
            .as_ref()
            .map(|s| text(ix, s).to_string())
            .or_else(|| f.root.as_ref().map(|r| r.0.clone()))
            .unwrap_or_else(|| "it".to_string());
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
                let d = Diagnostic::error(
                    CODE,
                    format!("`{callee}` changes `{place}`, so the call says `edit`"),
                )
                .at(at.with_label(format!("`{callee}` takes this argument as `edit`")))
                .with_help(help)
                .with_note(NOTE);
                if f.place && !piped {
                    d.with_fix(Fix {
                        description: format!("mark `{place}` with `edit`"),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit {
                            span: insert,
                            replacement: "edit ".to_string(),
                        }],
                    })
                } else {
                    d
                }
            }
            EditIssue::Unexpected { callee } => {
                let Some(at) = at() else { continue };
                let reads = if callee.ends_with('!') {
                    format!("`{callee}` only reads its arguments")
                } else {
                    format!("`{callee}` does not change this argument")
                };
                let mut d = Diagnostic::error(CODE, format!("{reads}: drop `edit`"))
                    .at(at.clone().with_label("marked `edit` here"))
                    .with_note(NOTE);
                if let Some(o) = &operand {
                    d = d.with_fix(Fix {
                        description: "drop `edit`".to_string(),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit {
                            span: ix.span(at.byte_start, o.byte_start),
                            replacement: String::new(),
                        }],
                    });
                }
                d
            }
            EditIssue::NotAPlace => {
                let Some(at) = at() else { continue };
                Diagnostic::error(CODE, format!("bind it first: `edit` marks a place (a variable, a field or an element), and `{place}` is not one"))
                    .at(at.with_label("not a place"))
                    .with_help(format!("`let mut v = {place}`, then pass `edit v` (and read `v` after the call for the change)"))
                    .with_note(NOTE)
            }
            EditIssue::OldMutRef => {
                let (Some(s), Some(o)) = (&span, &operand) else {
                    continue;
                };
                let written = text(ix, s);
                if !written.starts_with('&') {
                    continue; // `for p in mut v`, or a node the parser made for another form
                }
                let at = ix.span(s.byte_start, s.byte_end);
                if !is_argument_position(ix, s.byte_start) {
                    out.push(local_ref(ix, s, &place, at).with_kind("local-mut-ref"));
                    continue;
                }
                Diagnostic::error(
                    CODE,
                    format!(
                        "`&mut` is the old spelling of a changed argument: write `edit {place}`"
                    ),
                )
                .at(at.with_label("written `&mut`"))
                .with_note(NOTE)
                .with_fix(Fix {
                    description: format!("write `edit {place}`"),
                    applicability: Applicability::MachineApplicable,
                    edits: vec![Edit {
                        span: ix.span(s.byte_start, o.byte_start),
                        replacement: "edit ".to_string(),
                    }],
                })
            }
            EditIssue::Overlap { callee, other } => {
                let Some(at) = at() else { continue };
                let mut d = Diagnostic::error(CODE_OVERLAP, format!("`{callee}` is given `{place}` twice: two `edit` arguments reach the same place"))
                    .at(at.with_label("overlaps an earlier `edit` argument"))
                    .with_help("pass each place once; for two elements of one list use literal indices, `v.swap(i, j)`, or a copy (`let mut b = ..`, then `edit b`)")
                    .with_note("inside the call each `edit` parameter is the only name for its place");
                if let Some(o) = p.parser.span_at_address(*other) {
                    d = d.with_secondary(
                        ix.span(o.byte_start, o.byte_end)
                            .with_label("the earlier `edit` argument"),
                    );
                }
                d
            }
            EditIssue::ReceiverAlias { callee, receiver } => {
                let Some(at) = at() else { continue };
                let recv = p.parser.span_at_address(*receiver);
                let recv_text = recv
                    .as_ref()
                    .map(|r| text(ix, r).to_string())
                    .unwrap_or_else(|| "the receiver".to_string());
                let mut d = Diagnostic::error(CODE_OVERLAP, format!("`{callee}` is called on `{recv_text}` and given `edit {place}`: the receiver and an `edit` argument reach the same place"))
                    .at(at.with_label("reaches the receiver's place"))
                    .with_help(format!("pass a copy (`let mut b = {place}`, then `edit b`) and assign it back after the call, or make `{callee}` take the value it needs"))
                    .with_note("inside the call each `edit` parameter is the only name for its place, and the receiver is another name");
                if let Some(r) = recv {
                    d = d.with_secondary(
                        ix.span(r.byte_start, r.byte_end).with_label("the receiver"),
                    );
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
        out.push(d.with_kind(f.issue.kind()));
    }
}

/// WJ0220: `&mut x` outside an argument. For `let r = &mut x` with `x` a variable or a field path and `r` never
/// declared again or pointed elsewhere in its block, the fix drops the line and names `x` wherever `r` (or `*r`) was
/// used: the program then changes `x` itself, which is what it did through `r`.
fn local_ref(
    ix: &SourceIndex<'_>,
    s: &crate::parser::span_log::NodeSpan,
    place: &str,
    at: Span,
) -> Diagnostic {
    let before = ix.text()[..s.byte_start].trim_end();
    if before.ends_with(':') && open_bracket(before) == Some('{') {
        // `P { r: &mut x }`: a field holds a value, and no call is there to take `edit`
        return Diagnostic::error(CODE_LOCAL_REF, format!("`&mut` is not written in Windjammer: a field holds a value, not a reference to `{place}`"))
            .at(at.with_label("written `&mut`"))
            .with_help(format!("store the value (`{place}`, or `{place}.clone()` to keep both), and change the struct's field where `{place}` was changed"))
            .with_note("a place is changed by naming it; only a call's `edit` argument lends it");
    }
    let d = Diagnostic::error(CODE_LOCAL_REF, format!("`&mut` is not written in Windjammer: use `{place}` itself"))
        .at(at.with_label("written `&mut`"))
        .with_help(format!("write `{place}` where the reference was used; to let a function change it, pass `edit {place}`"))
        .with_note("a place is changed by naming it; only a call's `edit` argument lends it");
    match inline_local_ref(ix.text(), s.byte_start, s.byte_end, place) {
        Some(edits) => d.with_fix(Fix {
            description: format!("use `{place}` instead of the reference"),
            applicability: Applicability::MachineApplicable,
            edits: edits
                .into_iter()
                .map(|(a, b, r)| Edit {
                    span: ix.span(a, b),
                    replacement: r,
                })
                .collect(),
        }),
        None => d,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// One token of the `local_ref` fix's scan, with its byte range in the file.
struct Tok {
    token: crate::lexer::Token,
    start: usize,
    end: usize,
}

/// The file's tokens, with the expressions inside `${..}` lexed in place (a use of the reference there is a use too).
/// `None` when an interpolation's text is not where the lexer says it is.
fn file_tokens(text: &str) -> Option<Vec<Tok>> {
    use crate::lexer::{Lexer, StringPart, Token};
    let mut out = Vec::new();
    for t in Lexer::new(text).tokenize_with_locations() {
        let Token::InterpolatedString(parts) = &t.token else {
            out.push(Tok {
                token: t.token.clone(),
                start: t.byte_start,
                end: t.byte_end,
            });
            continue;
        };
        // the string itself is opaque; each `${expr}` is its own token run, fenced as `( expr )`
        out.push(Tok {
            token: Token::StringLiteral(String::new()),
            start: t.byte_start,
            end: t.byte_start,
        });
        let exprs = parts.iter().filter_map(|p| match p {
            StringPart::Expression(e) => Some(e),
            StringPart::Literal(_) => None,
        });
        // find each `${expr}` in the string's own text, in order
        let mut from = t.byte_start;
        for e in exprs {
            let hole = text.get(from..t.byte_end)?.find("${")? + from + 2;
            let at = hole + text.get(hole..t.byte_end)?.find(e.as_str())?;
            if text[hole..at].trim() != "" {
                return None;
            }
            from = at + e.len();
            out.push(Tok {
                token: Token::LParen,
                start: at,
                end: at,
            });
            for inner in Lexer::new(e).tokenize_with_locations() {
                if !matches!(inner.token, Token::Eof | Token::Newline) {
                    out.push(Tok {
                        token: inner.token,
                        start: at + inner.byte_start,
                        end: at + inner.byte_end,
                    });
                }
            }
            out.push(Tok {
                token: Token::RParen,
                start: at + e.len(),
                end: at + e.len(),
            });
        }
    }
    Some(out)
}

/// Whether the name at `k` is (part of) a pattern that binds it anew: between `let` / `for` / `if let` / `while let`
/// and its `=` / `in` on the same line, before a match arm's `=>`, or a closure's parameter.
fn binds_again(text: &str, toks: &[Tok], k: usize) -> bool {
    use crate::lexer::Token;
    // the lexer drops newlines: the line of token `k` is read from the text between tokens
    let broken = |a: usize, b: usize| {
        text.get(toks[a].end..toks[b].start)
            .is_some_and(|gap| gap.contains('\n'))
    };
    let mut line_start = k;
    while line_start > 0 && !broken(line_start - 1, line_start) {
        line_start -= 1;
    }
    let mut line_end = k;
    while line_end + 1 < toks.len()
        && !broken(line_end, line_end + 1)
        && toks[line_end + 1].token != Token::Eof
    {
        line_end += 1;
    }
    let line_end = line_end + 1;
    let before = &toks[line_start..k];
    if let Some(kw) = before
        .iter()
        .rposition(|t| matches!(t.token, Token::Let | Token::For))
    {
        if !before[kw..]
            .iter()
            .any(|t| matches!(t.token, Token::Assign | Token::In))
        {
            return true;
        }
    }
    // a match arm's pattern (or its guard) runs up to `=>` on its line
    let after = &toks[k..line_end];
    if after.iter().any(|t| t.token == Token::FatArrow)
        && !after
            .iter()
            .take_while(|t| t.token != Token::FatArrow)
            .any(|t| matches!(t.token, Token::Assign | Token::LBrace))
    {
        return true;
    }
    // `|r| ..`, `|a, r| ..`: an odd number of `|` before it on the line
    before.iter().filter(|t| t.token == Token::Pipe).count() % 2 == 1
}

/// The innermost bracket open at `k` (`{`, `(` or `[`), if any.
fn enclosing(toks: &[Tok], k: usize) -> Option<&crate::lexer::Token> {
    use crate::lexer::Token;
    let mut depth = 0usize;
    for t in toks[..k].iter().rev() {
        match t.token {
            Token::RBrace | Token::RParen | Token::RBracket => depth += 1,
            Token::LBrace | Token::LParen | Token::LBracket if depth == 0 => return Some(&t.token),
            Token::LBrace | Token::LParen | Token::LBracket => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Byte edits for the `local_ref` fix, or `None` when the rewrite is not certainly the same program. The scan reads
/// tokens, so text in strings, labels, fields of other values and struct-literal field names are never renamed, and a
/// pattern, a closure parameter or a field label of the same name gives up instead of guessing.
fn inline_local_ref(
    text: &str,
    start: usize,
    end: usize,
    place: &str,
) -> Option<Vec<(usize, usize, String)>> {
    use crate::lexer::Token;
    if !place
        .split('.')
        .all(|w| !w.is_empty() && w.chars().all(is_word))
    {
        return None; // an element `&mut v[i]` names a different place when `i` changes later
    }
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let head = text[line_start..start].trim();
    let rest = head.strip_prefix("let ")?.trim_start();
    let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
    let name: String = rest.chars().take_while(|c| is_word(*c)).collect();
    let after = rest[name.len()..].trim();
    let line_end = if text[end..].starts_with("\r\n") {
        end + 2
    } else if text[end..].starts_with('\n') {
        end + 1
    } else {
        return None;
    };
    if name.is_empty() || !(after == "=" || (after.starts_with(':') && after.ends_with('='))) {
        return None;
    }
    let toks = file_tokens(text)?;
    let first = toks.iter().position(|t| t.start >= end)?;
    // the block that holds the `let`: up to the `}` that closes it
    let mut depth = 0usize;
    let mut close = toks.len();
    for (i, t) in toks.iter().enumerate().skip(first) {
        match t.token {
            Token::LBrace => depth += 1,
            Token::RBrace if depth == 0 => {
                close = i;
                break;
            }
            Token::RBrace => depth -= 1,
            _ => {}
        }
    }
    let mut edits = vec![(line_start, line_end, String::new())];
    for k in first..close {
        if !matches!(&toks[k].token, Token::Ident(w) if *w == name) {
            continue;
        }
        // the lexer drops newlines: a line break between two tokens is read from the text
        let broken = |a: usize, b: usize| {
            text.get(toks[a].end..toks[b].start)
                .is_some_and(|gap| gap.contains('\n'))
        };
        let newline = Token::Newline;
        let prev = match k.checked_sub(1) {
            Some(i) if broken(i, k) => Some(&newline),
            Some(i) => Some(&toks[i].token),
            None => None,
        };
        let next = match toks.get(k + 1) {
            Some(_) if broken(k, k + 1) => Some(&newline),
            Some(t) => Some(&t.token),
            None => None,
        };
        if prev == Some(&Token::Dot) {
            continue; // `x.r`: a field of another value
        }
        if next == Some(&Token::Colon)
            && !binds_again(text, &toks, k)
            && matches!(
                prev,
                Some(Token::LBrace | Token::Comma | Token::LParen | Token::Newline)
            )
        {
            continue; // `Q { r: 5 }`, `f(r: 5)`: a field's or a parameter's label, not the reference
        }
        // `*r` is a dereference when it starts a statement, and a product when a value ends the line before it
        let starred = prev == Some(&Token::Star)
            && !k.checked_sub(2).is_some_and(|i| {
                !broken(i, k - 1)
                    && matches!(
                        toks[i].token,
                        Token::Ident(_)
                            | Token::RParen
                            | Token::RBracket
                            | Token::IntLiteral(_)
                            | Token::FloatLiteral(_)
                            | Token::StringLiteral(_)
                    )
            });
        // `Q { r }`, `Q {\n r,\n}` (or a block's last line `r`): a field named by shorthand is left to a person
        let shorthand = matches!(prev, Some(Token::LBrace | Token::Comma | Token::Newline))
            && matches!(next, Some(Token::RBrace | Token::Comma | Token::Newline))
            && enclosing(&toks, k) == Some(&Token::LBrace);
        let refused = matches!(
            prev,
            Some(Token::Let | Token::Mut | Token::For | Token::ColonColon)
        ) || matches!(
            next,
            Some(Token::Colon | Token::ColonColon | Token::FatArrow)
        ) || (!starred && next == Some(&Token::Assign))
            || shorthand
            || binds_again(text, &toks, k);
        if refused {
            return None; // declared again, pointed at another place, a label or a pattern: a person decides
        }
        let from = if starred {
            toks[k - 1].start
        } else {
            toks[k].start
        };
        edits.push((from, toks[k].end, place.to_string()));
    }
    Some(edits)
}

/// `param-write-unmarked`: the first change of a parameter declared without `edit`.
pub(super) fn param_write(
    f: &Found,
    p: &Parsed,
    ix: &SourceIndex<'_>,
    loc: &crate::check::locate::Locator<'_>,
) -> Option<Diagnostic> {
    debug_assert_eq!(f.binding.kind, Kind::Unmarked);
    let n = &f.binding.name;
    let ty = f
        .binding
        .ty
        .as_ref()
        .map(crate::parser::type_format::format_wj_type)
        .unwrap_or_else(|| "T".to_string());
    let at = loc.word(&f.at, n)?.with_label(super::label(f));
    let mut d = Diagnostic::error(CODE, format!("parameter `{n}` is changed but is not declared `edit`"))
        .at(at)
        .with_help(format!(
            "declare it `edit {n}: {ty}` and call with `edit` to change the caller's variable, or start the body with `let mut {n} = {n}` to change a private copy"
        ))
        .with_note(NOTE)
        .with_kind("param-write-unmarked");
    // the migration's default (`wj fix`): the caller sees the change, as it did before 0.50.0
    if let Some(s) = f
        .binding
        .param
        .and_then(|(params, i)| p.parser.param_span_at_address(params, i))
    {
        d = d
            .with_secondary(
                ix.span(s.byte_start, s.byte_end)
                    .with_label("declared without `edit`"),
            )
            .with_fix(Fix {
                description: format!("declare `edit {n}`"),
                applicability: Applicability::MachineApplicable,
                edits: vec![Edit {
                    span: ix.span(s.byte_start, s.byte_start),
                    replacement: "edit ".to_string(),
                }],
            });
    }
    Some(d)
}

/// `mut n: T` -> `n: T` and `let mut n = n` as the body's first line: drop `mut` and insert the line after the body's
/// opening brace (the first `{` after the parameter list), indented like the line after it.
fn copy_edits(
    ix: &SourceIndex<'_>,
    s: &crate::parser::span_log::NodeSpan,
    n: &str,
) -> Option<Vec<Edit>> {
    let text = ix.text();
    let written = &text[s.byte_start..s.byte_end];
    let mut_len = written.len() - written.trim_start_matches("mut").len();
    let after_mut = written[mut_len..].len() - written[mut_len..].trim_start().len();
    // the body's `{`: the first `{` after the parameter that no `;` precedes (a bodiless trait method has none)
    let open = s.byte_end + text[s.byte_end..].find(['{', ';'])?;
    if text.as_bytes()[open] != b'{' {
        return None;
    }
    let rest = &text[open + 1..];
    // the file's own line ending: a CRLF file stays CRLF
    let nl = if text[..open].ends_with('\r') || rest.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let same_line = rest[..rest.find('\n').unwrap_or(rest.len())].trim_end_matches('\r');
    let insert = if same_line.trim().is_empty() {
        let next_line = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or("");
        let indent: String = next_line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let indent = if indent.is_empty() {
            "    ".to_string()
        } else {
            indent
        };
        Edit {
            span: ix.span(open + 1, open + 1),
            replacement: format!("{nl}{indent}let mut {n} = {n}"),
        }
    } else {
        // the body goes on after `{` (`fn f(mut n: int) { n += 1 }`): the copy gets its own line and the body the next
        let line_start = text[..open].rfind('\n').map_or(0, |i| i + 1);
        let outer: String = text[line_start..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let gap = same_line.len() - same_line.trim_start().len();
        Edit {
            span: ix.span(open + 1, open + 1 + gap),
            replacement: format!("{nl}{outer}    let mut {n} = {n}{nl}{outer}    "),
        }
    };
    Some(vec![
        Edit {
            span: ix.span(s.byte_start, s.byte_start + mut_len + after_mut),
            replacement: String::new(),
        },
        insert,
    ])
}

/// The old parameter forms in every declaration of a file: `x: &mut T` (fix: `edit x: T`) and `mut x: T`.
pub(super) fn declarations(p: &Parsed, ix: &SourceIndex<'_>, out: &mut Vec<Diagnostic>) {
    fn params(
        p: &Parsed,
        ix: &SourceIndex<'_>,
        ps: &[Parameter<'_>],
        has_body: bool,
        out: &mut Vec<Diagnostic>,
    ) {
        for (i, param) in ps.iter().enumerate() {
            if param.name == "self" || param.pattern.is_some() {
                continue;
            }
            let Some(s) = p.parser.param_span_at_address(ps.as_ptr() as usize, i) else {
                continue;
            };
            let at = ix.span(s.byte_start, s.byte_end);
            let written = text(ix, &s);
            let n = &param.name;
            if let Type::MutableReference(inner) = &param.type_ {
                let ty = written
                    .split_once("&mut")
                    .map(|(_, t)| t.trim().to_string())
                    .unwrap_or_else(|| crate::parser::type_format::format_wj_type(inner));
                out.push(
                    Diagnostic::error(CODE, format!("`{n}: &mut ..` is the old spelling of a changed parameter: write `edit {n}: {ty}`"))
                        .at(at.with_label("written `&mut`"))
                        .with_note(NOTE)
                        .with_kind("old-mut-ref-param")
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
                    .with_note(NOTE)
                    .with_kind("old-mut-param");
                // `mut n` was a private copy: the same program is `n` and `let mut n = n` first in the body
                // a bodiless trait method has no copy to make: dropping `mut` is the whole fix
                let edits = if has_body {
                    copy_edits(ix, &s, n)
                } else {
                    let written = &ix.text()[s.byte_start..s.byte_end];
                    let cut = written.len() - written.trim_start_matches("mut").trim_start().len();
                    Some(vec![Edit {
                        span: ix.span(s.byte_start, s.byte_start + cut),
                        replacement: String::new(),
                    }])
                };
                if let Some(edits) = edits {
                    d = d.with_fix(Fix {
                        description: format!("copy `{n}` into `let mut {n} = {n}`"),
                        applicability: Applicability::MachineApplicable,
                        edits,
                    });
                }
                out.push(d);
            }
        }
    }
    fn items(p: &Parsed, ix: &SourceIndex<'_>, its: &[Item<'_>], out: &mut Vec<Diagnostic>) {
        for item in its {
            match item {
                Item::Function { decl, .. } => params(p, ix, &decl.parameters, true, out),
                Item::Impl { block, .. } => block
                    .functions
                    .iter()
                    .for_each(|f| params(p, ix, &f.parameters, true, out)),
                Item::Trait { decl, .. } => decl
                    .methods
                    .iter()
                    .for_each(|m| params(p, ix, &m.parameters, m.body.is_some(), out)),
                Item::Mod { items: inner, .. } => items(p, ix, inner, out),
                _ => {}
            }
        }
    }
    items(p, ix, &p.program.items, out);
}
